//! LLVM backend: lowers the merged AST to textual LLVM IR (.ll) that calls the
//! same lumen_* runtime ABI the asm backend (codegen.rs) uses. The shared
//! runtime keeps output byte-identical to the interpreter and the asm backend.
//!
//! Values are NaN-boxed i64 and most ops route through the runtime, but proven
//! int/float locals are unboxed (raw i64/double, branch-on-compare), proven-int
//! slots stay raw across a loop, and non-escaping collections are arena-placed.

use crate::ast::*;
use crate::dispatch::DynPlan;
use crate::exports::{
    AbiParamKind, AbiRet, AbiScalar, ExportFn, ExportPlan,
};
use std::collections::HashMap;
use std::fmt::Write;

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

#[derive(Debug, Clone)]
pub(crate) struct LlvmDbgBuilder {
    pub(crate) is_windows: bool,
    nodes: Vec<String>,
    loc_cache: HashMap<(usize, usize), usize>,
}

impl LlvmDbgBuilder {
    pub(crate) fn new(file_path: &str, is_windows: bool) -> Self {
        let normalized = file_path.replace('\\', "/");
        let (dir, fname) = match normalized.rsplit_once('/') {
            Some((d, f)) if !d.is_empty() => (d, f),
            Some((_, f)) => (".", f),
            None => (".", normalized.as_str()),
        };
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let nodes = vec![
            // !0: compile unit
            "distinct !DICompileUnit(language: DW_LANG_C99, file: !1, producer: \"Lumen\", isOptimized: false, runtimeVersion: 0, emissionKind: FullDebug)".to_string(),
            // !1: file
            format!("!DIFile(filename: \"{}\", directory: \"{}\")", esc(fname), esc(dir)),
            // !2: subroutine type
            "!DISubroutineType(types: !3)".to_string(),
            // !3: void return / empty types
            "!{null}".to_string(),
            // !4: generic 64-bit Lumen value / scalar type
            "!DIBasicType(name: \"i64\", size: 64, encoding: DW_ATE_signed)".to_string(),
            // !5: Dwarf Version
            "!{i32 2, !\"Dwarf Version\", i32 4}".to_string(),
            // !6: Debug Info Version
            "!{i32 2, !\"Debug Info Version\", i32 3}".to_string(),
            // !7: CodeView (used in module flags when Windows)
            "!{i32 2, !\"CodeView\", i32 1}".to_string(),
        ];
        LlvmDbgBuilder {
            is_windows,
            nodes,
            loc_cache: HashMap::new(),
        }
    }

    pub(crate) fn alloc_subprogram(&mut self, name: &str, line: usize) -> usize {
        let id = self.nodes.len();
        let l = line.max(1);
        let esc = name.replace('\\', "\\\\").replace('"', "\\\"");
        self.nodes.push(format!(
            "distinct !DISubprogram(name: \"{esc}\", scope: !1, file: !1, line: {l}, type: !2, scopeLine: {l}, spFlags: DISPFlagDefinition, unit: !0)"
        ));
        id
    }

    pub(crate) fn local_var(&mut self, name: &str, line: usize, sp: usize) -> usize {
        let id = self.nodes.len();
        let l = line.max(1);
        let name = crate::imports::source_name(name);
        let esc = name.replace('\\', "\\\\").replace('"', "\\\"");
        self.nodes.push(format!(
            "!DILocalVariable(name: \"{esc}\", scope: !{sp}, file: !1, line: {l}, type: !4)"
        ));
        id
    }

    pub(crate) fn loc(&mut self, line: usize, sp: usize) -> usize {
        let l = line.max(1);
        if let Some(&id) = self.loc_cache.get(&(l, sp)) {
            return id;
        }
        let id = self.nodes.len();
        self.nodes.push(format!("!DILocation(line: {l}, column: 1, scope: !{sp})"));
        self.loc_cache.insert((l, sp), id);
        id
    }

    pub(crate) fn annotate_calls(&mut self, ir: &str, default_line: usize, sp: usize) -> String {
        let mut out = String::with_capacity(ir.len() + 64);
        let mut cur_line = default_line.max(1);
        for line in ir.lines() {
            let trimmed = line.trim_start();
            if let Some(n_str) = trimmed
                .strip_prefix("; dbg_line: ")
                .and_then(|s| s.trim().parse::<usize>().ok())
            {
                cur_line = n_str.max(1);
                continue;
            }
            if let Some(n_str) = trimmed
                .strip_prefix("store i32 ")
                .and_then(|s| s.split(',').next())
                .and_then(|s| s.trim().parse::<usize>().ok())
            {
                cur_line = n_str.max(1);
            } else if let Some(n_str) = trimmed
                .strip_prefix("call void @lumen_set_line(i32 ")
                .and_then(|s| s.split(')').next())
                .and_then(|s| s.trim().parse::<usize>().ok())
            {
                cur_line = n_str.max(1);
            }
            let is_call = trimmed.starts_with("call ")
                || trimmed.starts_with("tail call ")
                || trimmed.starts_with("musttail call ")
                || trimmed.contains(" = call ")
                || trimmed.contains(" = tail call ")
                || trimmed.contains(" = notail call ")
                || trimmed.contains(" = musttail call ");
            if is_call && !line.contains("!dbg ") {
                let loc = self.loc(cur_line, sp);
                let _ = writeln!(out, "{line}, !dbg !{loc}");
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        out
    }

    pub(crate) fn emit_footer(&self, out: &mut String) {
        out.push_str("\n!llvm.dbg.cu = !{!0}\n");
        if self.is_windows {
            out.push_str("!llvm.module.flags = !{!5, !6, !7}\n");
        } else {
            out.push_str("!llvm.module.flags = !{!5, !6}\n");
        }
        for (i, n) in self.nodes.iter().enumerate() {
            let _ = writeln!(out, "!{i} = {n}");
        }
    }
}

pub struct LlvmGen {
    /// Do not inline Lumen functions, so traces list every frame.
    keep_frames: bool,
    pub(crate) decls: String,   // declare lines (deduped via `declared`)
    pub(crate) globals: String, // private string/const globals
    pub(crate) body: String,    // all function definitions

    pub(crate) declared: std::collections::HashSet<String>,
    pub(crate) str_count: usize,
    str_cache: HashMap<String, String>,
    /// Field descriptors for `lumen_ffi_struct_arg`, by struct name (None:
    /// the struct has fields a Lumen value cannot fill).
    struct_descs: HashMap<String, Option<String>>,
    // Literal text -> global i64 slot caching the runtime string (PERF-04).
    lit_slots: HashMap<String, String>,
    pub(crate) tmp: usize, // SSA value counter, per fn (reset in gen_fn)
    pub(crate) lbl: usize, // label counter, per fn

    pub(crate) fns: HashMap<String, FnDef>,
    pub(crate) structs: HashMap<String, StructDef>,
    pub(crate) methods: HashMap<(String, String), FnDef>,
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
    pub(crate) extern_abis: HashMap<String, String>,
    /// Library named by each extern's block, for error messages.
    extern_libs: HashMap<String, String>,
    pub(crate) gpu_arch: String,
    pub(crate) target_triple: String,
    pub(crate) dbg: Option<LlvmDbgBuilder>,
}

// Statically known receiver kind used to disambiguate method dispatch. This is
// deliberately conservative: only literals, constructors, self, annotated
// fields/params, and locals copied from those are treated as known. Anything
// else is Unknown and must resolve without guessing.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RecvKind {
    Struct(String),
    List,
    Map,
    Str,
}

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
    dbg_sp: Option<usize>,
    dbg_line: usize,
    dbg_vars: Vec<(String, String, usize)>,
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
            decls: String::new(),
            globals: String::new(),
            body: String::new(),
            declared: std::collections::HashSet::new(),
            str_count: 0,
            str_cache: HashMap::new(),
            struct_descs: HashMap::new(),
            lit_slots: HashMap::new(),
            tmp: 0,
            lbl: 0,
            fns: HashMap::new(),
            structs: HashMap::new(),
            methods: HashMap::new(),
            externs: HashMap::new(),
            struct_sources: HashMap::new(),
            info: crate::types::IntInfo::default(),
            arena: crate::escape::ArenaSet::new(),
            raw_syms: std::collections::HashSet::new(),
            dyn_count: 0,
            cabi: crate::cabi::CLayout::default(),
            statics: HashMap::new(),
            value_statics: Vec::new(),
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

    pub fn with_debug_info(mut self, file_path: &str) -> Self {
        let is_win = self.target_triple.contains("windows");
        self.dbg = Some(LlvmDbgBuilder::new(file_path, is_win));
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

    /// The `lumen_ffi_struct_arg` descriptor global for repr(C) struct
    /// `name`, emitted once; None when a field cannot be filled from a Lumen
    /// value.
    fn struct_desc(&mut self, name: &str) -> Option<String> {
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

    fn add_str(&mut self, s: &str) -> String {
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
        self.str_cache.insert(s.to_string(), gep.clone());
        gep
    }

    // Emit a string literal value. The runtime builds the string on first
    // use and caches it in a per-literal global, so a literal inside a loop
    // costs one load instead of two allocations per evaluation (PERF-04).
    fn emit_str_lit(&mut self, s: &str, out: &mut String) -> String {
        self.need("lumen_str_lit", "i64 @lumen_str_lit(ptr, i64, ptr)");
        let g = self.add_str(s);
        let slot = if let Some(slot) = self.lit_slots.get(s) {
            slot.clone()
        } else {
            let slot = format!("@.strlit{}", self.lit_slots.len());
            let _ = writeln!(self.globals, "{slot} = internal global i64 0");
            self.lit_slots.insert(s.to_string(), slot.clone());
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

    fn generate_impl(
        &mut self,
        prog: &Program,
        exports: Option<&ExportPlan>,
    ) -> Result<String, String> {
        let is_lib = exports.is_some();
        let ptr_size = if self.target_triple.starts_with("wasm32") { 4 } else { 8 };
        let data_model = if self.target_triple.contains("linux") || self.target_triple.contains("darwin") {
            crate::cabi::DataModel::Lp64
        } else {
            crate::cabi::DataModel::Llp64
        };
        self.cabi = crate::cabi::CLayout::from_program_full(
            prog,
            &HashMap::new(),
            ptr_size,
            data_model,
        )?;
        crate::nogc::check_program(prog)?;
        self.emit_statics(prog)?;
        self.info = crate::types::analyze(prog);
        self.arena = crate::escape::analyze(prog);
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
                            .insert(ef.name.clone(), crate::cabi::canonical_extern(ef, data_model));
                        self.extern_libs.insert(ef.name.clone(), b.lib.clone());
                        self.extern_abis.insert(ef.name.clone(), b.abi.clone());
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

        // top-level stmts become the entry fn body
        let mut top: Vec<Stmt> = Vec::new();
        for item in prog {
            match item {
                // Value statics are set, in source order, before the other
                // top-level statements.
                Item::Static { name, value, .. }
                    if self.value_static_sym(name).is_some() =>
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
            if self.cabi.get(&sname).is_some() || f.has_attr("nogc") {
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
        self.raw_syms = fns
            .iter()
            .filter(|f| !Self::fn_is_nogc(f) && self.raw_pair_eligible(f))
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
                    let def = self.gen_fn(&format!("lmraw_{}", f.name), f, None, true)?;
                    self.body.push_str(&def);
                }
            }
        }
        let methods: Vec<((String, String), FnDef)> = self
            .methods
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for ((sname, _), f) in &methods {
            if self.cabi.get(sname).is_some() || f.has_attr("nogc") {
                let nsym = Self::nogc_msym(sname, &f.name);
                let ndef = self.gen_nogc_fn(&nsym, f, Some(sname))?;
                self.body.push_str(&ndef);
                let wdef = self.gen_nogc_boxed_wrapper(
                    &Self::msym(sname, &f.name),
                    &nsym,
                    f,
                    Some(sname),
                )?;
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
            let unwind = if self.target_triple.contains("windows") { " uwtable" } else { "" };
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
            dbg.emit_footer(&mut out);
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

    fn gen_export_wrapper(&mut self, f: &ExportFn) -> String {
        self.need("llvm.frameaddress.p0", "ptr @llvm.frameaddress.p0(i32)");
        self.need("lumen_export_enter", "i32 @lumen_export_enter(ptr)");
        self.need("lumen_export_leave", "void @lumen_export_leave(ptr)");
        self.need("lumen_library_init", "i64 @lumen_library_init()");
        self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
        self.need("lumen_from_double", "i64 @lumen_from_double(double)");
        self.need("lumen_export_i64", "i64 @lumen_export_i64(i64)");
        self.need("lumen_export_f64", "double @lumen_export_f64(i64)");

        let mut params: Vec<String> = Vec::new();
        let mut alias_params: Vec<String> = Vec::new();
        if let Some(sz) = f.sret_size {
            let arr_sz = sz.max(1);
            params.push(format!("ptr sret([{arr_sz} x i8]) %__sret"));
            alias_params.push("ptr".to_string());
        }
        for (i, p) in f.c_params.iter().enumerate() {
            params.push(format!("{} %p{i}", p.llvm_type));
            if p.llvm_type.starts_with("ptr ") {
                alias_params.push("ptr".to_string());
            } else {
                alias_params.push(p.llvm_type.clone());
            }
        }
        let ret_ty = if f.fallible {
            "i32".to_string()
        } else if f.sret_size.is_some() {
            "void".to_string()
        } else {
            match &f.ret {
                AbiRet::Void => "void".to_string(),
                AbiRet::Scalar(s) => s.llvm_name().to_string(),
                AbiRet::Str => "ptr".to_string(),
                AbiRet::Ptr(_) => "ptr".to_string(),
                AbiRet::Handle => "i64".to_string(),
                AbiRet::Struct(n, sz) => self.struct_return_type(n, *sz),
            }
        };
        let extension = match &f.ret {
            AbiRet::Scalar(s) if !f.fallible => {
                crate::struct_abi::extension(&self.target_triple, s.lumen_name())
            }
            _ => "",
        };
        let mut s = String::new();
        let export_attr = if self.target_triple.starts_with("wasm32") {
            format!(" \"wasm-export-name\"=\"{}\"", f.name)
        } else if self.target_triple.contains("windows") {
            " uwtable".to_string()
        } else {
            String::new()
        };
        let _ = writeln!(
            s,
            "define {}{} @{}({}){} {{",
            crate::struct_abi::before_result(extension),
            ret_ty,
            f.symbol,
            params.join(", "),
            export_attr
        );
        s.push_str("entry:\n");
        if f.fallible {
            self.need("lumen_try_push", "ptr @lumen_try_push()");
            self.need("lumen_setjmp", "i32 @lumen_setjmp(ptr) returns_twice");
            self.need("lumen_caught_msg", "i64 @lumen_caught_msg()");
            self.need("lumen_clear_last_error", "void @lumen_clear_last_error()");
            self.need(
                "lumen_store_last_error",
                "void @lumen_store_last_error(i64)",
            );
            self.need("lumen_try_pop", "void @lumen_try_pop()");
            s.push_str("  %guard = alloca [256 x i8], align 16\n");
            s.push_str("  %gbuf = call ptr @lumen_try_push()\n");
            s.push_str("  %gjmp = call i32 @lumen_setjmp(ptr %gbuf)\n");
            s.push_str("  %gfailed = icmp ne i32 %gjmp, 0\n");
            s.push_str("  br i1 %gfailed, label %caught, label %guarded\n");
            s.push_str("guarded:\n");
        }
        s.push_str("  %fb = call ptr @llvm.frameaddress.p0(i32 0)\n");
        s.push_str("  %first = call i32 @lumen_export_enter(ptr %fb)\n");
        s.push_str("  %needs_init = icmp ne i32 %first, 0\n");
        s.push_str("  br i1 %needs_init, label %init, label %ready\n");
        s.push_str("init:\n");
        s.push_str("  %_libinit = call i64 @lumen_library_init()\n");
        s.push_str("  br label %ready\n");
        s.push_str("ready:\n");

        let mut args = Vec::new();
        for (i, p) in f.params.iter().enumerate() {
            let start = f.slots[i].0;
            let b = format!("%b{i}");
            match &p.kind {
                AbiParamKind::Scalar(sc) => match sc {
                    AbiScalar::F16 => {
                        self.need("lumen_raw_f16_to_f32", "float @lumen_raw_f16_to_f32(i16)");
                        let f32v = format!("%hf{i}");
                        let f64v = format!("%hd{i}");
                        let _ = writeln!(s, "  {f32v} = call float @lumen_raw_f16_to_f32(i16 %p{start})");
                        let _ = writeln!(s, "  {f64v} = fpext float {f32v} to double");
                        let _ = writeln!(s, "  {b} = call i64 @lumen_from_double(double {f64v})");
                    }
                    AbiScalar::Bf16 => {
                        self.need("lumen_raw_bf16_to_f32", "float @lumen_raw_bf16_to_f32(i16)");
                        let f32v = format!("%bf{i}");
                        let f64v = format!("%bd{i}");
                        let _ = writeln!(s, "  {f32v} = call float @lumen_raw_bf16_to_f32(i16 %p{start})");
                        let _ = writeln!(s, "  {f64v} = fpext float {f32v} to double");
                        let _ = writeln!(s, "  {b} = call i64 @lumen_from_double(double {f64v})");
                    }
                    AbiScalar::F32 => {
                        let d = format!("%fd{i}");
                        let _ = writeln!(s, "  {d} = fpext float %p{start} to double");
                        let _ = writeln!(s, "  {b} = call i64 @lumen_from_double(double {d})");
                    }
                    AbiScalar::F64 => {
                        let _ = writeln!(
                            s,
                            "  {b} = call i64 @lumen_from_double(double %p{start})"
                        );
                    }
                    AbiScalar::Bool => {
                        self.need("lumen_bool", "i64 @lumen_bool(i32)");
                        let c = format!("%c{i}");
                        let z = format!("%z{i}");
                        let _ = writeln!(s, "  {c} = icmp ne i8 %p{start}, 0");
                        let _ = writeln!(s, "  {z} = zext i1 {c} to i32");
                        let _ = writeln!(s, "  {b} = call i64 @lumen_bool(i32 {z})");
                    }
                    AbiScalar::I64 | AbiScalar::Isize | AbiScalar::U64 | AbiScalar::Usize => {
                        let _ = writeln!(
                            s,
                            "  {b} = call i64 @lumen_from_int(i64 %p{start})"
                        );
                    }
                    other => {
                        let ty = other.llvm_name();
                        let x = format!("%x{i}");
                        let op = if other.is_signed() { "sext" } else { "zext" };
                        let _ = writeln!(s, "  {x} = {op} {ty} %p{start} to i64");
                        let _ = writeln!(s, "  {b} = call i64 @lumen_from_int(i64 {x})");
                    }
                },
                AbiParamKind::Str => {
                    self.need("lumen_str_new_len", "i64 @lumen_str_new_len(ptr, i64)");
                    let _ = writeln!(
                        s,
                        "  {b} = call i64 @lumen_str_new_len(ptr %p{start}, i64 %p{})",
                        start + 1
                    );
                }
                AbiParamKind::Ptr(_) => {
                    let _ = writeln!(s, "  %q{i} = ptrtoint ptr %p{start} to i64");
                    let _ = writeln!(s, "  {b} = call i64 @lumen_from_int(i64 %q{i})");
                }
                AbiParamKind::Handle => {
                    let _ = writeln!(
                        s,
                        "  {b} = call i64 @lumen_from_int(i64 %p{start})"
                    );
                }
                AbiParamKind::Struct(_, sz) => {
                    self.need("lumen_cbuf_new_copy", "i64 @lumen_cbuf_new_copy(ptr, i64)");
                    if f.c_params[start].llvm_type.starts_with("ptr") {
                        let _ = writeln!(
                            s,
                            "  {b} = call i64 @lumen_cbuf_new_copy(ptr %p{start}, i64 {sz})"
                        );
                    } else {
                        let ity = &f.c_params[start].llvm_type;
                        let sb = format!("%sb{i}");
                        let _ = writeln!(s, "  {sb} = alloca {ity}, align 8");
                        let _ = writeln!(s, "  store {ity} %p{start}, ptr {sb}, align 8");
                        let _ = writeln!(
                            s,
                            "  {b} = call i64 @lumen_cbuf_new_copy(ptr {sb}, i64 {sz})"
                        );
                    }
                }
                AbiParamKind::Slice { elem_size, elem_kind, .. } => {
                    self.need(
                        "lumen_list_from_cbytes",
                        "i64 @lumen_list_from_cbytes(ptr, i64, i64, i64)",
                    );
                    let _ = writeln!(
                        s,
                        "  {b} = call i64 @lumen_list_from_cbytes(ptr %p{start}, i64 %p{}, i64 {elem_size}, i64 {elem_kind})",
                        start + 1
                    );
                }
                AbiParamKind::Callback { arity, float_mask, ret_kind, .. } => {
                    self.need(
                        "lumen_export_cb_wrap",
                        "i64 @lumen_export_cb_wrap(ptr, i64, i64, i64)",
                    );
                    let _ = writeln!(
                        s,
                        "  {b} = call i64 @lumen_export_cb_wrap(ptr %p{start}, i64 {arity}, i64 {}, i64 {ret_kind})",
                        *float_mask as i64
                    );
                }
            }
            args.push(format!("i64 {b}"));
        }

        let _ = writeln!(
            s,
            "  %r = call i64 @lm_{}({})",
            f.name,
            args.join(", ")
        );

        if f.fallible {
            if let (AbiRet::Struct(_, sz), Some(oi)) = (&f.ret, f.out_index) {
                self.need("lumen_export_struct_copy", "void @lumen_export_struct_copy(i64, ptr, i64)");
                let _ = writeln!(
                    s,
                    "  call void @lumen_export_struct_copy(i64 %r, ptr %p{oi}, i64 {sz})"
                );
            } else {
                let converted = self.gen_export_value(&f.ret, &mut s);
                if let (Some((val, ty)), Some(oi)) = (converted, f.out_index) {
                    let _ = writeln!(s, "  store {ty} {val}, ptr %p{oi}");
                }
            }
            s.push_str("  call void @lumen_try_pop()\n  call void @lumen_clear_last_error()\n");
            s.push_str("  call void @lumen_export_leave(ptr %fb)\n  ret i32 0\n");
            s.push_str("caught:\n");
            s.push_str("  %emsg = call i64 @lumen_caught_msg()\n");
            s.push_str("  call void @lumen_store_last_error(i64 %emsg)\n");
            // %fb is defined after the guard; the frame address is the same.
            s.push_str("  %fb_caught = call ptr @llvm.frameaddress.p0(i32 0)\n");
            s.push_str("  call void @lumen_export_leave(ptr %fb_caught)\n");
            s.push_str("  ret i32 1\n");
        } else if let Some(sz) = f.sret_size {
            self.need("lumen_export_struct_copy", "void @lumen_export_struct_copy(i64, ptr, i64)");
            let _ = writeln!(
                s,
                "  call void @lumen_export_struct_copy(i64 %r, ptr %__sret, i64 {sz})"
            );
            s.push_str("  call void @lumen_export_leave(ptr %fb)\n  ret void\n");
        } else {
            match self.gen_export_value(&f.ret, &mut s) {
                Some((val, ty)) => {
                    s.push_str("  call void @lumen_export_leave(ptr %fb)\n");
                    let _ = writeln!(s, "  ret {ty} {val}");
                }
                None => s.push_str("  call void @lumen_export_leave(ptr %fb)\n  ret void\n"),
            }
        }
        s.push_str("}\n");
        // Static-library consumers link the public name directly. The DLL uses
        // the .def mapping (public -> lumen_export_<name>) instead, so the alias
        // is inert there.
        let alias_sig = format!("{} ({})", ret_ty, alias_params.join(", "));
        let _ = writeln!(s, "@{0} = alias {1}, ptr @{2}", f.name, alias_sig, f.symbol);
        s
    }

    /// Convert the boxed `%r` result into the declared C return type, emitting
    /// the validating runtime call. Returns (value, LLVM type).
    fn gen_export_value(&mut self, ret: &AbiRet, s: &mut String) -> Option<(String, String)> {
        match ret {
            AbiRet::Void => None,
            AbiRet::Scalar(AbiScalar::F16) => {
                self.need("lumen_raw_f32_to_f16", "i16 @lumen_raw_f32_to_f16(float)");
                s.push_str("  %outd = call double @lumen_export_f64(i64 %r)\n");
                s.push_str("  %outf = fptrunc double %outd to float\n");
                s.push_str("  %out = call i16 @lumen_raw_f32_to_f16(float %outf)\n");
                Some(("%out".into(), "i16".into()))
            }
            AbiRet::Scalar(AbiScalar::Bf16) => {
                self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                s.push_str("  %outd = call double @lumen_export_f64(i64 %r)\n");
                s.push_str("  %outf = fptrunc double %outd to float\n");
                s.push_str("  %out = call i16 @lumen_raw_f32_to_bf16(float %outf)\n");
                Some(("%out".into(), "i16".into()))
            }
            AbiRet::Scalar(AbiScalar::F32) => {
                s.push_str("  %outd = call double @lumen_export_f64(i64 %r)\n");
                s.push_str("  %out = fptrunc double %outd to float\n");
                Some(("%out".into(), "float".into()))
            }
            AbiRet::Scalar(AbiScalar::F64) => {
                s.push_str("  %out = call double @lumen_export_f64(i64 %r)\n");
                Some(("%out".into(), "double".into()))
            }
            AbiRet::Scalar(AbiScalar::Bool) => {
                self.need("lumen_export_bool", "i8 @lumen_export_bool(i64)");
                s.push_str("  %out = call i8 @lumen_export_bool(i64 %r)\n");
                Some(("%out".into(), "i8".into()))
            }
            AbiRet::Scalar(sc) => {
                s.push_str("  %out = call i64 @lumen_export_i64(i64 %r)\n");
                if sc.int_bytes() == 8 {
                    Some(("%out".into(), "i64".into()))
                } else {
                    let ty = sc.llvm_name();
                    let _ = writeln!(s, "  %outi = trunc i64 %out to {ty}");
                    Some(("%outi".into(), ty.into()))
                }
            }
            AbiRet::Str => {
                self.need("lumen_export_str", "ptr @lumen_export_str(i64)");
                s.push_str("  %out = call ptr @lumen_export_str(i64 %r)\n");
                Some(("%out".into(), "ptr".into()))
            }
            AbiRet::Ptr(_) => {
                self.need("lumen_export_ptr", "i64 @lumen_export_ptr(i64)");
                s.push_str("  %outp = call i64 @lumen_export_ptr(i64 %r)\n");
                s.push_str("  %out = inttoptr i64 %outp to ptr\n");
                Some(("%out".into(), "ptr".into()))
            }
            AbiRet::Handle => {
                self.need("lumen_export_handle", "i64 @lumen_export_handle(i64)");
                s.push_str("  %out = call i64 @lumen_export_handle(i64 %r)\n");
                Some(("%out".into(), "i64".into()))
            }
            AbiRet::Struct(n, sz) => {
                self.need("lumen_export_struct_copy", "void @lumen_export_struct_copy(i64, ptr, i64)");
                let ity = self.struct_return_type(n, *sz);
                // Whole registers are loaded, so the buffer is rounded up.
                let alloc_ty = format!("[{} x i64]", sz.div_ceil(8).max(1));
                let _ = writeln!(s, "  %sretb = alloca {alloc_ty}, align 8");
                let _ = writeln!(s, "  store {alloc_ty} zeroinitializer, ptr %sretb, align 8");
                let _ = writeln!(s, "  call void @lumen_export_struct_copy(i64 %r, ptr %sretb, i64 {sz})");
                let _ = writeln!(s, "  %out = load {ity}, ptr %sretb, align 8");
                Some(("%out".into(), ity))
            }
        }
    }

    /// Compute the effective byte address of a resolved C pointer/struct/array
    /// access: 64-bit base + dynamic scaled indices + constant offset.
    fn gen_caccess_addr(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let b = self.gen_expr(&acc.base, ctx, out)?;
        let addr_i = self.unbox_addr(&b, out);
        // A null base reports `null pointer dereference`, as in the
        // interpreter. Without the check a provably null load is UB that
        // LLVM deletes, and the program carried on silently (SYS-12).
        self.need("lumen_null_deref", "void @lumen_null_deref() noreturn cold");
        let isnull = self.vreg();
        let bad = self.label("pn_null");
        let ok = self.label("pn_ok");
        let _ = writeln!(out, "  {isnull} = icmp eq i64 {addr_i}, 0");
        let _ = writeln!(out, "  br i1 {isnull}, label %{bad}, label %{ok}");
        let _ = writeln!(out, "{bad}:\n  call void @lumen_null_deref()\n  unreachable\n{ok}:");
        let mut p = self.vreg();
        let _ = writeln!(out, "  {p} = inttoptr i64 {addr_i} to ptr");
        for (idx_expr, stride) in &acc.dyn_terms {
            let idx = if self.known_int(idx_expr, ctx) {
                self.eval_int(idx_expr, ctx, out)?
            } else {
                let iv = self.gen_expr(idx_expr, ctx, out)?;
                self.unbox_int(&iv, out)
            };
            let step = if *stride == 1 {
                idx
            } else {
                let st = self.vreg();
                let _ = writeln!(out, "  {st} = mul i64 {idx}, {}", *stride as i64);
                st
            };
            let next = self.vreg();
            let _ = writeln!(out, "  {next} = getelementptr i8, ptr {p}, i64 {step}");
            p = next;
        }
        if acc.const_offset != 0 {
            let next = self.vreg();
            let _ = writeln!(
                out,
                "  {next} = getelementptr i8, ptr {p}, i64 {}",
                acc.const_offset
            );
            p = next;
        }
        Ok(p)
    }

    fn resolve_caccess_ty(&self, e: &Expr, ctx: &Ctx) -> Option<crate::cabi::CType> {
        crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)
            .ok()
            .flatten()
            .filter(|acc| acc.bit_offset.is_none() && acc.by_value_root().is_none())
            .map(|acc| acc.ty)
    }

    fn ctype_is_int_scalar(ty: &crate::cabi::CType) -> bool {
        use crate::cabi::CType;
        matches!(
            ty,
            CType::I8
                | CType::I16
                | CType::I32
                | CType::I64
                | CType::U8
                | CType::U16
                | CType::U32
                | CType::U64
                | CType::Ptr(_)
        )
    }

    /// `i1` that says whether a by-value C variable holds C memory.
    fn gen_is_c_memory(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        self.need("lumen_is_c_memory", "i32 @lumen_is_c_memory(i64)");
        let base = self.gen_expr(&acc.base, ctx, out)?;
        let held = self.vreg();
        let bit = self.vreg();
        let _ = writeln!(out, "  {held} = call i32 @lumen_is_c_memory(i64 {base})");
        let _ = writeln!(out, "  {bit} = icmp ne i32 {held}, 0");
        Ok(bit)
    }

    /// Run `c` when a by-value C variable holds C memory, and otherwise
    /// `ordinary` with the variable treated as unannotated.
    fn gen_by_what_it_holds(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        root: &str,
        ctx: &mut Ctx,
        out: &mut String,
        c: impl FnOnce(&mut Self, &mut Ctx, &mut String) -> Result<(), String>,
        ordinary: impl FnOnce(&mut Self, &mut Ctx, &mut String) -> Result<(), String>,
    ) -> Result<(), String> {
        let bit = self.gen_is_c_memory(acc, ctx, out)?;
        let (memory, value, done) = (self.label("c_mem"), self.label("c_val"), self.label("c_done"));
        let _ = writeln!(out, "  br i1 {bit}, label %{memory}, label %{value}\n{memory}:");
        c(self, ctx, out)?;
        let _ = writeln!(out, "  br label %{done}\n{value}:");
        let ty = ctx.var_types.remove(root);
        let res = ordinary(self, ctx, out);
        if let Some(ty) = ty {
            ctx.var_types.insert(root.to_string(), ty);
        }
        res?;
        let _ = writeln!(out, "  br label %{done}\n{done}:");
        Ok(())
    }

    /// Read the expression `e`, which resolved to the C access `acc`.
    fn gen_caccess_read(
        &mut self,
        e: &Expr,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let Some(root) = acc.by_value_root() else {
            return self.gen_caccess_load(acc, ctx, out);
        };
        let slot = self.vreg();
        let _ = writeln!(out, "  {slot} = alloca i64");
        let store = |v: String, out: &mut String| {
            let _ = writeln!(out, "  store i64 {v}, ptr {slot}");
        };
        self.gen_by_what_it_holds(
            acc,
            root,
            ctx,
            out,
            |g, ctx, out| g.gen_caccess_load(acc, ctx, out).map(|v| store(v, out)),
            |g, ctx, out| g.gen_expr(e, ctx, out).map(|v| store(v, out)),
        )?;
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
        Ok(r)
    }

    fn gen_caccess_load(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        use crate::cabi::CType;
        if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
            return Err("cannot read C aggregate as scalar".into());
        }
        let a = self.gen_caccess_addr(acc, ctx, out)?;
        let vol = if acc.is_volatile { " volatile" } else { "" };
        let align = if acc.is_volatile {
            String::new()
        } else {
            format!(", align {}", acc.align.max(1))
        };
        if let Some((bit_pos, width)) = acc.bit_offset {
            let ubytes = if matches!(acc.ty, CType::Bool) {
                1
            } else {
                acc.ty.int_bytes().max(1)
            };
            let llty = format!("i{}", ubytes * 8);
            let raw = self.vreg();
            let _ = writeln!(out, "  {raw} = load{vol} {llty}, ptr {a}{align}");
            let z = if ubytes < 8 {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = zext {llty} {raw} to i64");
                r
            } else {
                raw
            };
            let sh = if bit_pos != 0 {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = lshr i64 {z}, {bit_pos}");
                r
            } else {
                z
            };
            let mask: u64 = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            let masked = self.vreg();
            let _ = writeln!(out, "  {masked} = and i64 {sh}, {mask}");
            if matches!(acc.ty, CType::Bool) {
                let c = self.vreg();
                let _ = writeln!(out, "  {c} = icmp ne i64 {masked}, 0");
                return Ok(self.box_bool(&c, out));
            }
            let final_v = if acc.ty.is_signed() && width > 0 && width < 64 {
                let shift = 64 - width;
                let s1 = self.vreg();
                let _ = writeln!(out, "  {s1} = shl i64 {masked}, {shift}");
                let s2 = self.vreg();
                let _ = writeln!(out, "  {s2} = ashr i64 {s1}, {shift}");
                s2
            } else {
                masked
            };
            return Ok(self.box_int(&final_v, out));
        }
        match &acc.ty {
            CType::I8 => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
                let x = self.vreg();
                let _ = writeln!(out, "  {x} = sext i8 {v} to i64");
                Ok(self.box_int(&x, out))
            }
            CType::I16 => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i16, ptr {a}{align}");
                let x = self.vreg();
                let _ = writeln!(out, "  {x} = sext i16 {v} to i64");
                Ok(self.box_int(&x, out))
            }
            CType::I32 => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i32, ptr {a}{align}");
                let x = self.vreg();
                let _ = writeln!(out, "  {x} = sext i32 {v} to i64");
                Ok(self.box_int(&x, out))
            }
            CType::U8 => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
                let x = self.vreg();
                let _ = writeln!(out, "  {x} = zext i8 {v} to i64");
                Ok(self.box_int(&x, out))
            }
            CType::U16 => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i16, ptr {a}{align}");
                let x = self.vreg();
                let _ = writeln!(out, "  {x} = zext i16 {v} to i64");
                Ok(self.box_int(&x, out))
            }
            CType::U32 => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i32, ptr {a}{align}");
                let x = self.vreg();
                let _ = writeln!(out, "  {x} = zext i32 {v} to i64");
                Ok(self.box_int(&x, out))
            }
            CType::I64 | CType::U64 | CType::Ptr(_) | CType::FnPtr => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i64, ptr {a}{align}");
                Ok(self.box_int(&v, out))
            }
            CType::F16 | CType::Bf16 => {
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let ht = if matches!(acc.ty, CType::F16) { "half" } else { "bfloat" };
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} {ht}, ptr {a}{align}");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = fpext {ht} {v} to double");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {d})");
                Ok(r)
            }
            CType::F32 => {
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} float, ptr {a}{align}");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = fpext float {v} to double");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {d})");
                Ok(r)
            }
            CType::F64 => {
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} double, ptr {a}{align}");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {v})");
                Ok(r)
            }
            CType::Bool => {
                let v = self.vreg();
                let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
                let c = self.vreg();
                let _ = writeln!(out, "  {c} = icmp ne i8 {v}, 0");
                Ok(self.box_bool(&c, out))
            }
            CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => unreachable!(),
        }
    }

    fn gen_caccess_store(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        v: &str,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        use crate::cabi::CType;
        if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
            return Err("cannot write C aggregate as scalar".into());
        }
        let a = self.gen_caccess_addr(acc, ctx, out)?;
        let vol = if acc.is_volatile { " volatile" } else { "" };
        let align = if acc.is_volatile {
            String::new()
        } else {
            format!(", align {}", acc.align.max(1))
        };
        if let Some((bit_pos, width)) = acc.bit_offset {
            let ubytes = if matches!(acc.ty, CType::Bool) {
                1
            } else {
                acc.ty.int_bytes().max(1)
            };
            let llty = format!("i{}", ubytes * 8);
            let nval = if matches!(acc.ty, CType::Bool) {
                self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                let t = self.vreg();
                let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {v})");
                let c = self.vreg();
                let _ = writeln!(out, "  {c} = icmp ne i32 {t}, 0");
                let z = self.vreg();
                let _ = writeln!(out, "  {z} = zext i1 {c} to i64");
                z
            } else {
                self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                let n = self.vreg();
                let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {v})");
                n
            };
            let mask: u64 = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            let clear_mask = !(mask.wrapping_shl(bit_pos as u32));
            let mval = self.vreg();
            let _ = writeln!(out, "  {mval} = and i64 {nval}, {mask}");
            let sval = if bit_pos != 0 {
                let s = self.vreg();
                let _ = writeln!(out, "  {s} = shl i64 {mval}, {bit_pos}");
                s
            } else {
                mval
            };
            let cur_raw = self.vreg();
            let _ = writeln!(out, "  {cur_raw} = load{vol} {llty}, ptr {a}{align}");
            let cur64 = if ubytes < 8 {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = zext {llty} {cur_raw} to i64");
                r
            } else {
                cur_raw
            };
            let cleared = self.vreg();
            let _ = writeln!(out, "  {cleared} = and i64 {cur64}, {}", clear_mask as i64);
            let combined = self.vreg();
            let _ = writeln!(out, "  {combined} = or i64 {cleared}, {sval}");
            let to_store = if ubytes < 8 {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = trunc i64 {combined} to {llty}");
                r
            } else {
                combined
            };
            let _ = writeln!(out, "  store{vol} {llty} {to_store}, ptr {a}{align}");
            return Ok(());
        }
        match &acc.ty {
            CType::F16 => {
                self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                let f = self.vreg();
                let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                let h = self.vreg();
                let _ = writeln!(out, "  {h} = fptrunc float {f} to half");
                let _ = writeln!(out, "  store{vol} half {h}, ptr {a}{align}");
            }
            CType::Bf16 => {
                self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                let f = self.vreg();
                let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                let u = self.vreg();
                let _ = writeln!(out, "  {u} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                let h = self.vreg();
                let _ = writeln!(out, "  {h} = bitcast i16 {u} to bfloat");
                let _ = writeln!(out, "  store{vol} bfloat {h}, ptr {a}{align}");
            }
            CType::F32 => {
                self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                let f = self.vreg();
                let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                let _ = writeln!(out, "  store{vol} float {f}, ptr {a}{align}");
            }
            CType::F64 => {
                self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                let _ = writeln!(out, "  store{vol} double {d}, ptr {a}{align}");
            }
            CType::Bool => {
                self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                let t = self.vreg();
                let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {v})");
                let c = self.vreg();
                let _ = writeln!(out, "  {c} = icmp ne i32 {t}, 0");
                let b = self.vreg();
                let _ = writeln!(out, "  {b} = zext i1 {c} to i8");
                let _ = writeln!(out, "  store{vol} i8 {b}, ptr {a}{align}");
            }
            CType::I8 | CType::I16 | CType::I32 | CType::U8 | CType::U16 | CType::U32 => {
                self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                let n = self.vreg();
                let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {v})");
                let llty = match &acc.ty {
                    CType::I8 | CType::U8 => "i8",
                    CType::I16 | CType::U16 => "i16",
                    _ => "i32",
                };
                let t = self.vreg();
                let _ = writeln!(out, "  {t} = trunc i64 {n} to {llty}");
                let _ = writeln!(out, "  store{vol} {llty} {t}, ptr {a}{align}");
            }
            CType::I64 | CType::U64 => {
                self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                let n = self.vreg();
                let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {v})");
                let _ = writeln!(out, "  store{vol} i64 {n}, ptr {a}{align}");
            }
            CType::Ptr(_) | CType::FnPtr => {
                self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                let n = self.vreg();
                let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {v})");
                let _ = writeln!(out, "  store{vol} i64 {n}, ptr {a}{align}");
            }
            CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => unreachable!(),
        }
        Ok(())
    }

    /// Store the boxed value `v` to `target`, which resolved to `acc`.
    fn gen_caccess_write(
        &mut self,
        target: &Expr,
        acc: &crate::cabi::ResolvedCAccess,
        v: &str,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        let Some(root) = acc.by_value_root() else {
            return self.gen_caccess_store(acc, v, ctx, out);
        };
        self.gen_by_what_it_holds(
            acc,
            root,
            ctx,
            out,
            |g, ctx, out| g.gen_caccess_store(acc, v, ctx, out),
            |g, ctx, out| g.gen_assign(target, v, ctx, out),
        )
    }

    fn gen_caccess_store_expr(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        value: &Expr,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        use crate::cabi::CType;
        if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
            return Err("cannot write C aggregate as scalar".into());
        }
        if acc.bit_offset.is_some() {
            let v = self.gen_expr(value, ctx, out)?;
            return self.gen_caccess_store(acc, &v, ctx, out);
        }
        let vol = if acc.is_volatile { " volatile" } else { "" };
        let align = if acc.is_volatile {
            String::new()
        } else {
            format!(", align {}", acc.align.max(1))
        };
        match &acc.ty {
            CType::F32 | CType::F64 if self.known_float(value, ctx) => {
                let d = self.eval_float(value, ctx, out)?;
                let a = self.gen_caccess_addr(acc, ctx, out)?;
                if matches!(acc.ty, CType::F32) {
                    let f = self.vreg();
                    let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                    let _ = writeln!(out, "  store{vol} float {f}, ptr {a}{align}");
                } else {
                    let _ = writeln!(out, "  store{vol} double {d}, ptr {a}{align}");
                }
                Ok(())
            }
            ty if Self::ctype_is_int_scalar(ty) && self.known_int(value, ctx) => {
                let n = self.eval_int(value, ctx, out)?;
                let a = self.gen_caccess_addr(acc, ctx, out)?;
                match ty {
                    CType::I8 | CType::U8 => {
                        let t = self.vreg();
                        let _ = writeln!(out, "  {t} = trunc i64 {n} to i8");
                        let _ = writeln!(out, "  store{vol} i8 {t}, ptr {a}{align}");
                    }
                    CType::I16 | CType::U16 => {
                        let t = self.vreg();
                        let _ = writeln!(out, "  {t} = trunc i64 {n} to i16");
                        let _ = writeln!(out, "  store{vol} i16 {t}, ptr {a}{align}");
                    }
                    CType::I32 | CType::U32 => {
                        let t = self.vreg();
                        let _ = writeln!(out, "  {t} = trunc i64 {n} to i32");
                        let _ = writeln!(out, "  store{vol} i32 {t}, ptr {a}{align}");
                    }
                    CType::I64 | CType::U64 | CType::Ptr(_) => {
                        let _ = writeln!(out, "  store{vol} i64 {n}, ptr {a}{align}");
                    }
                    _ => unreachable!(),
                }
                Ok(())
            }
            _ => {
                let v = self.gen_expr(value, ctx, out)?;
                self.gen_caccess_store(acc, &v, ctx, out)
            }
        }
    }

    pub(crate) fn gen_fn(
        &mut self,
        sym: &str,
        f: &FnDef,
        struct_hint: Option<String>,
        raw_var: bool,
    ) -> Result<String, String> {
        self.tmp = 0;
        self.lbl = 0;
        let no_raw = has_trybody(&f.body) || std::env::var("LUMEN_NO_RAWSLOT").is_ok();
        let raw_slots: std::collections::HashSet<String> = if no_raw {
            std::collections::HashSet::new()
        } else {
            self.info.int_vars.get(&f.name).cloned().unwrap_or_default()
        };
        let raw_fslots: std::collections::HashSet<String> = if no_raw {
            std::collections::HashSet::new()
        } else {
            self.info
                .float_vars
                .get(&f.name)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|n| !raw_slots.contains(n) && n != "self")
                .collect()
        };
        let infallible = self.dbg.is_none()
            && raw_var
            && !has_trybody(&f.body)
            && stmts_infallible(&f.body, &f.name, &raw_slots, &raw_fslots);
        let fn_line = first_src_line(&f.body);
        let dbg_sp = self.dbg.as_mut().map(|d| d.alloc_subprogram(sym, fn_line));
        let mut ctx = Ctx {
            local_kinds: HashMap::new(),
            var_types: HashMap::new(),
            locals: HashMap::new(),
            func: f.name.clone(),
            loops: Vec::new(),
            try_depth: 0,
            self_slot: None,
            has_try: has_trybody(&f.body),
            arena_now: false,
            // arena only if this fn has at least one eligible local AND no try
            // (an exception unwinds past our ret-time reset; v1 plays safe).
            has_arena: !has_trybody(&f.body)
                && self.arena.iter().any(|(fname, _)| fname == &f.name),
            // Raw-int slots: proven-int locals held unboxed. Off for try-functions
            // (setjmp/volatile-slot hazard) and when LUMEN_NO_RAWSLOT is set.
            raw_slots,
            raw_fslots,
            raw_var,
            infallible,
            dbg_sp,
            dbg_line: fn_line,
            dbg_vars: Vec::new(),
        };

        // signature: i64 (i64 %a0, ...). `self` is already a regular param named
        // "self" in f.params for methods (the parser puts it there), so we do NOT
        // add an extra one - just lower every param uniformly.
        let mut params: Vec<String> = Vec::new();
        let mut prologue = String::new();
        for (i, p) in f.params.iter().enumerate() {
            let slot = format!("%p{i}.slot");
            if ctx.raw_var {
                params.push(format!("i64 %a{i}"));
                let _ = writeln!(prologue, "  {slot} = alloca i64");
                let _ = writeln!(prologue, "  store i64 %a{i}, ptr {slot}");
            } else {
                params.push(format!("i64 %a{i}"));
                if ctx.raw_fslots.contains(&p.name) {
                    let _ = writeln!(prologue, "  {slot} = alloca double");
                    let fp = self.vreg();
                    let _ = writeln!(prologue, "  {fp} = bitcast i64 %a{i} to double");
                    let _ = writeln!(prologue, "  store double {fp}, ptr {slot}");
                } else {
                    let _ = writeln!(prologue, "  {slot} = alloca i64");
                    // A raw-int param arrives boxed on the boxed entry ABI: unbox once
                    // here so the slot holds a plain i64 like other raw slots.
                    if ctx.raw_slots.contains(&p.name) && p.name != "self" {
                        self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                        let sa = self.vreg();
                        let _ = writeln!(prologue, "  {sa} = call i64 @lumen_to_int(i64 %a{i})");
                        let _ = writeln!(prologue, "  store i64 {sa}, ptr {slot}");
                    } else {
                        let _ = writeln!(prologue, "  store i64 %a{i}, ptr {slot}");
                    }
                }
            }
            ctx.locals.insert(p.name.clone(), slot.clone());
            ctx.dbg_vars.push((p.name.clone(), slot.clone(), fn_line));
            if let Some(kind) = self.type_recv_kind(&p.ty) {
                ctx.local_kinds.insert(p.name.clone(), kind);
            }
            if !matches!(p.ty, Type::Unknown) {
                ctx.var_types.insert(p.name.clone(), p.ty.clone());
            }
            if p.name == "self" {
                ctx.self_slot = Some(slot);
            }
        }
        // `self` is always an instance of the enclosing struct, regardless of
        // the declared parameter type.
        if let Some(hint) = struct_hint {
            ctx.local_kinds.insert("self".into(), RecvKind::Struct(hint));
        }

        let sig = params.join(", ");
        let fn_attrs = self.llvm_fn_attrs(f, sym == "lm_main");
        // Windows: unwind tables on every function, as Clang emits them, so
        // stack walkers can get through functions LLVM proves cannot throw;
        // and the function's name before its entry for error traces
        // (codegen::FN_NAME_MAGIC). An explicit alignment would move the
        // entry off the aligned address, so those functions go unnamed.
        let (unwind, name_prefix) = if self.target_triple.contains("windows") {
            let prefix = if f.attr_arg("align").is_none() {
                fn_name_prefix(&f.name)
            } else {
                String::new()
            };
            (" uwtable", prefix)
        } else {
            ("", String::new())
        };
        let dbg_fn = match ctx.dbg_sp {
            Some(sp) => format!(" !dbg !{sp}"),
            None => String::new(),
        };
        let mut b = String::new();
        if ctx.raw_var {
            let _ = writeln!(b, "define internal fastcc i64 @{sym}({sig}){unwind}{fn_attrs}{name_prefix}{dbg_fn} {{");
        } else {
            let _ = writeln!(b, "define i64 @{sym}({sig}){unwind}{fn_attrs}{name_prefix}{dbg_fn} {{");
        }
        b.push_str("entry:\n");
        let annotated_prologue = match (ctx.dbg_sp, self.dbg.as_mut()) {
            (Some(sp), Some(dbg)) => dbg.annotate_calls(&prologue, fn_line, sp),
            _ => prologue,
        };
        b.push_str(&annotated_prologue);
        // Arena frame: mark on entry, reset before every ret. The token lives in
        // a fixed alloca so all rets can load it.
        if ctx.has_arena {
            self.need("lumen_arena_mark", "i64 @lumen_arena_mark()");
            self.need("lumen_arena_reset", "void @lumen_arena_reset(i64)");
            b.push_str("  %arena.tok = alloca i64\n");
            let mdbg = match (ctx.dbg_sp, self.dbg.as_mut()) {
                (Some(sp), Some(dbg)) => format!(", !dbg !{}", dbg.loc(fn_line, sp)),
                _ => String::new(),
            };
            let _ = writeln!(b, "  %arena.m = call i64 @lumen_arena_mark(){mdbg}");
            b.push_str("  store i64 %arena.m, ptr %arena.tok\n");
        }

        let mut bodytext = String::new();
        let mut terminated = false;
        for st in &f.body {
            self.gen_stmt(st, &mut ctx, &mut bodytext, &mut terminated)?;
            if terminated {
                break;
            }
        }
        // Hoist every `alloca` out of the body into the entry block. LLVM requires
        // an alloca to dominate all its uses; emitting them lazily inside branch
        // blocks breaks that. Our allocas never depend on runtime values, so
        // moving them to entry is always safe.
        let mut hoisted = String::new();
        let mut rest = String::new();
        for line in bodytext.lines() {
            if line.trim_start().contains(" = alloca ") {
                hoisted.push_str(line);
                hoisted.push('\n');
            } else if self.keep_frames {
                rest.push_str(&keep_frame_across_call(line, sym));
                rest.push('\n');
            } else {
                rest.push_str(line);
                rest.push('\n');
            }
        }
        // setjmp hazard: our custom lumen_longjmp restores callee-saved regs +
        // rsp, so any value LLVM keeps in a register across the setjmp is stale
        // after a catch. The C-standard fix is `volatile` on locals live across
        // setjmp. We apply it to every slot load/store in functions that contain
        // a try - this blocks mem2reg from promoting them into clobbered regs.
        // Functions with no try are untouched, so they keep full -O2 speed.
        if has_trybody(&f.body) {
            rest = rest
                .replace("  store i64 ", "  store volatile i64 ")
                .replace(" = load i64, ptr ", " = load volatile i64, ptr ");
        }
        b.push_str(&hoisted);
        if let Some(sp) = ctx.dbg_sp {
            if !ctx.dbg_vars.is_empty() {
                self.need("llvm.dbg.declare", "void @llvm.dbg.declare(metadata, metadata, metadata)");
                for (vname, slot, vline) in &ctx.dbg_vars {
                    if let Some(dbg) = &mut self.dbg {
                        let var_id = dbg.local_var(vname, *vline, sp);
                        let loc_id = dbg.loc(*vline, sp);
                        let _ = writeln!(
                            b,
                            "  call void @llvm.dbg.declare(metadata ptr {slot}, metadata !{var_id}, metadata !DIExpression()), !dbg !{loc_id}"
                        );
                    }
                }
            }
            if let Some(dbg) = &mut self.dbg {
                rest = dbg.annotate_calls(&rest, fn_line, sp);
            }
        }
        b.push_str(&rest);
        if !terminated {
            if ctx.raw_var {
                // unreachable: raw variants are only emitted for functions the
                // types fixpoint proved end in a Return. Keep the IR valid.
                b.push_str("  ret i64 0\n");
            } else {
                // implicit `return nil`
                if ctx.has_arena {
                    b.push_str("  %arena.r0 = load i64, ptr %arena.tok\n");
                    b.push_str("  call void @lumen_arena_reset(i64 %arena.r0)\n");
                }
                b.push_str("  ret i64 9221964661971222528\n");
            }
        }
        b.push_str("}\n\n");
        Ok(b)
    }

    // ---- statements ----
    fn gen_stmt(
        &mut self,
        s: &Stmt,
        ctx: &mut Ctx,
        out: &mut String,
        term: &mut bool,
    ) -> Result<(), String> {
        match s {
            Stmt::SrcLine(n) => {
                ctx.dbg_line = (*n).max(1) as usize;
                if ctx.infallible {
                    return Ok(());
                }
                let dbg_suf = match (ctx.dbg_sp, self.dbg.as_mut()) {
                    (Some(sp), Some(dbg)) => format!(", !dbg !{}", dbg.loc(ctx.dbg_line, sp)),
                    _ => String::new(),
                };
                // store directly to the runtime's line global instead of calling
                // lumen_set_line - a call is an optimization barrier on every
                // statement. Matches the asm backend (mov [rip+lumen_current_line]).
                // In try-functions we keep the CALL: a bare store can be sunk or
                // reordered across the custom setjmp/longjmp, scrambling which
                // line a fault reports. The call is opaque, so it stays put.
                if ctx.has_try {
                    self.need("lumen_set_line", "void @lumen_set_line(i32)");
                    let _ = writeln!(out, "  call void @lumen_set_line(i32 {n}){dbg_suf}");
                } else {
                    if self.declared.insert("@lumen_current_line".into()) {
                        self.decls
                            .push_str("@lumen_current_line = external global i32\n");
                    }
                    let _ = writeln!(out, "  store i32 {n}, ptr @lumen_current_line{dbg_suf}");
                }
            }
            Stmt::Let { name, ty, value, .. } => {
                // Evaluate RHS before updating var_types so `let p = p.x` sees the old type.
                if ctx.raw_slots.contains(name) {
                    let rv = self.eval_int(value, ctx, out)?;
                    if !matches!(ty, Type::Unknown) {
                        ctx.var_types.insert(name.clone(), ty.clone());
                    } else {
                        ctx.var_types.remove(name);
                    }
                    let slot = match ctx.locals.get(name) {
                        Some(s) => s.clone(),
                        None => {
                            let s = format!("%l.{}", sanitize(name));
                            let _ = writeln!(out, "  {s} = alloca i64");
                            ctx.locals.insert(name.clone(), s.clone());
                            ctx.dbg_vars.push((name.clone(), s.clone(), ctx.dbg_line));
                            s
                        }
                    };
                    let _ = writeln!(out, "  store i64 {rv}, ptr {slot}");
                    return Ok(());
                }
                if ctx.raw_fslots.contains(name) {
                    let fv = self.eval_float(value, ctx, out)?;
                    if !matches!(ty, Type::Unknown) {
                        ctx.var_types.insert(name.clone(), ty.clone());
                    } else {
                        ctx.var_types.remove(name);
                    }
                    let slot = match ctx.locals.get(name) {
                        Some(s) => s.clone(),
                        None => {
                            let s = format!("%l.{}", sanitize(name));
                            let _ = writeln!(out, "  {s} = alloca double");
                            ctx.locals.insert(name.clone(), s.clone());
                            ctx.dbg_vars.push((name.clone(), s.clone(), ctx.dbg_line));
                            s
                        }
                    };
                    let _ = writeln!(out, "  store double {fv}, ptr {slot}");
                    return Ok(());
                }
                // If this local is arena-eligible, flag the upcoming literal so it
                // emits the _arena constructor. Reset right after the initializer.
                let was = ctx.arena_now;
                ctx.arena_now =
                    ctx.has_arena && self.arena.contains(&(ctx.func.clone(), name.clone()));
                let v = self.gen_expr(value, ctx, out)?;
                ctx.arena_now = was;
                if !matches!(ty, Type::Unknown) {
                    ctx.var_types.insert(name.clone(), ty.clone());
                } else if let Expr::Cast { ty: cast_ty, .. } = value {
                    ctx.var_types.insert(name.clone(), cast_ty.clone());
                } else if let Some(st) =
                    crate::cabi::extern_struct_return(value, &self.struct_sources, &self.cabi)
                {
                    ctx.var_types.insert(name.clone(), st);
                } else {
                    ctx.var_types.remove(name);
                }
                match self.infer_recv_kind(value, ctx) {
                    Some(kind) => {
                        ctx.local_kinds.insert(name.clone(), kind);
                    }
                    None => {
                        ctx.local_kinds.remove(name);
                    }
                }
                let slot = match ctx.locals.get(name) {
                    Some(s) => s.clone(),
                    None => {
                        let s = format!("%l.{}", sanitize(name));
                        let _ = writeln!(out, "  {s} = alloca i64");
                        ctx.locals.insert(name.clone(), s.clone());
                        ctx.dbg_vars.push((name.clone(), s.clone(), ctx.dbg_line));
                        s
                    }
                };
                let _ = writeln!(out, "  store i64 {v}, ptr {slot}");
            }
            Stmt::DerefAssign { ptr, value } => {
                let deref = Expr::Deref(Box::new(ptr.clone()));
                match crate::cabi::resolve_access(&deref, &self.cabi, &ctx.var_types)? {
                    Some(acc) => self.gen_caccess_store_expr(&acc, value, ctx, out)?,
                    None => {
                        return Err(
                            "dereference assignment requires a typed pointer (*T)".into(),
                        );
                    }
                }
            }
            Stmt::Assign { target, value } => {
                // Raw-int or raw-float slot target: store the unboxed value directly.
                // A `static` that no local shadows is not a slot: the type
                // analysis may still call it an int, but the store must reach
                // the global through the general path below.
                let static_target = matches!(target, Expr::Ident(n)
                    if !ctx.locals.contains_key(n)
                        && (self.statics.contains_key(n) || self.value_static_sym(n).is_some()));
                if let Expr::Ident(n) = target.clone() {
                    let n = &n;
                    if static_target {
                    } else if ctx.raw_slots.contains(n) {
                        let rv = self.eval_int(value, ctx, out)?;
                        let slot = match ctx.locals.get(n) {
                            Some(s) => s.clone(),
                            None => {
                                let s = format!("%l.{}", sanitize(n));
                                let _ = writeln!(out, "  {s} = alloca i64");
                                ctx.locals.insert(n.clone(), s.clone());
                                s
                            }
                        };
                        let _ = writeln!(out, "  store i64 {rv}, ptr {slot}");
                        return Ok(());
                    }
                    if !static_target && ctx.raw_fslots.contains(n) {
                        let fv = self.eval_float(value, ctx, out)?;
                        let slot = match ctx.locals.get(n) {
                            Some(s) => s.clone(),
                            None => {
                                let s = format!("%l.{}", sanitize(n));
                                let _ = writeln!(out, "  {s} = alloca double");
                                ctx.locals.insert(n.clone(), s.clone());
                                s
                            }
                        };
                        let _ = writeln!(out, "  store double {fv}, ptr {slot}");
                        return Ok(());
                    }
                }
                if matches!(target, Expr::Index { .. } | Expr::Field { .. }) {
                    if let Some(acc) =
                        crate::cabi::resolve_access(target, &self.cabi, &ctx.var_types)?
                    {
                        let Some(root) = acc.by_value_root() else {
                            self.gen_caccess_store_expr(&acc, value, ctx, out)?;
                            return Ok(());
                        };
                        self.gen_by_what_it_holds(
                            &acc,
                            root,
                            ctx,
                            out,
                            |g, ctx, out| g.gen_caccess_store_expr(&acc, value, ctx, out),
                            |g, ctx, out| {
                                let v = g.gen_expr(value, ctx, out)?;
                                g.gen_assign(target, &v, ctx, out)
                            },
                        )?;
                        return Ok(());
                    }
                }
                let v = self.gen_expr(value, ctx, out)?;
                if let Expr::Ident(n) = target {
                    match self.infer_recv_kind(value, ctx) {
                        Some(kind) => {
                            ctx.local_kinds.insert(n.clone(), kind);
                        }
                        None => {
                            ctx.local_kinds.remove(n);
                        }
                    }
                }
                self.gen_assign(target, &v, ctx, out)?;
            }
            Stmt::ExprStmt(e) => {
                let _ = self.gen_expr(e, ctx, out)?;
            }
            Stmt::Return(opt) => {
                let v = match opt {
                    Some(e) if ctx.raw_var => {
                        // raw variant: compute directly in i64 and return i64.
                        self.eval_int(e, ctx, out)?
                    }
                    Some(e) => self.gen_expr(e, ctx, out)?,
                    None if ctx.raw_var => "0".to_string(),
                    None => {
                        self.need("lumen_nil", "i64 @lumen_nil()");
                        let n = self.vreg();
                        let _ = writeln!(out, "  {n} = call i64 @lumen_nil()");
                        n
                    }
                };
                if ctx.try_depth > 0 {
                    self.need("lumen_try_pop", "void @lumen_try_pop()");
                    for _ in 0..ctx.try_depth {
                        let _ = writeln!(out, "  call void @lumen_try_pop()");
                    }
                }
                // free this frame's arena objects before returning. Safe: escape
                // analysis guarantees no arena local is the returned value.
                if ctx.has_arena {
                    let t = self.vreg();
                    let _ = writeln!(out, "  {t} = load i64, ptr %arena.tok");
                    let _ = writeln!(out, "  call void @lumen_arena_reset(i64 {t})");
                }
                let _ = writeln!(out, "  ret i64 {v}");
                *term = true;
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.gen_if(cond, then, elifs, els, ctx, out, term)?;
            }
            Stmt::While { cond, body } => {
                let before = ctx.local_kinds.clone();
                let before_types = ctx.var_types.clone();
                let top = self.label("wtop");
                let bodyl = self.label("wbody");
                let end = self.label("wend");
                let _ = writeln!(out, "  br label %{top}");
                let _ = writeln!(out, "{top}:");
                let c = self.gen_truthy(cond, ctx, out)?;
                let _ = writeln!(out, "  br i1 {c}, label %{bodyl}, label %{end}");
                let _ = writeln!(out, "{bodyl}:");
                if self.stmts_alloc(body, ctx) || std::env::var("LUMEN_NO_POLLSKIP").is_ok() {
                    self.gc_poll(out);
                }
                ctx.loops.push((top.clone(), end.clone(), ctx.try_depth));
                let mut t = false;
                for st in body {
                    self.gen_stmt(st, ctx, out, &mut t)?;
                    if t {
                        break;
                    }
                }
                ctx.loops.pop();
                if !t {
                    let _ = writeln!(out, "  br label %{top}");
                }
                let _ = writeln!(out, "{end}:");
                Self::keep_only_stable_local_kinds(&before, &before_types, ctx);
            }
            Stmt::For { var, iter, body } => {
                let before = ctx.local_kinds.clone();
                let before_types = ctx.var_types.clone();
                // `for i in range(n)` and `for i in range(lo, hi)` have the same
                // iteration semantics as `lo..hi`. Lower them to the counter loop
                // instead of materializing a boxed list and then copying it
                // (LB-07 step 1). `range(...)` used as a value still allocates.
                let step_bounds = match iter {
                    Expr::Call { callee, args } => match &**callee {
                        Expr::Ident(n) if n == "range" => match args.as_slice() {
                            [lo, hi, st] => Some((lo, hi, st)),
                            _ => None,
                        },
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
                Self::keep_only_stable_local_kinds(&before, &before_types, ctx);
            }
            Stmt::Break => {
                if let Some((_, end, target_try_depth)) = ctx.loops.last().cloned() {
                    self.need("lumen_try_pop", "void @lumen_try_pop()");
                    for _ in target_try_depth..ctx.try_depth {
                        let _ = writeln!(out, "  call void @lumen_try_pop()");
                    }
                    let _ = writeln!(out, "  br label %{end}");
                    *term = true;
                } else {
                    return Err("break outside loop".into());
                }
            }
            Stmt::Continue => {
                if let Some((cont, _, target_try_depth)) = ctx.loops.last().cloned() {
                    self.need("lumen_try_pop", "void @lumen_try_pop()");
                    for _ in target_try_depth..ctx.try_depth {
                        let _ = writeln!(out, "  call void @lumen_try_pop()");
                    }
                    let _ = writeln!(out, "  br label %{cont}");
                    *term = true;
                } else {
                    return Err("continue outside loop".into());
                }
            }
            Stmt::Raise(e) => {
                let v = self.gen_expr(e, ctx, out)?;
                // mirror asm: stringify the raised value before raising, so
                // `raise 404` becomes the message "404" (lumen_cstr only reads
                // OBJ_STR; a raw int would yield an empty message otherwise).
                self.need("lumen_to_str", "i64 @lumen_to_str(i64)");
                self.need("lumen_raise", "i64 @lumen_raise(i64)");
                self.need("lumen_reraise", "i64 @lumen_reraise(i64)");
                let reraise = crate::desugar::is_cleanup_reraise(e);
                let raise = if reraise { "lumen_reraise" } else { "lumen_raise" };
                let s = self.vreg();
                let _ = writeln!(out, "  {s} = call i64 @lumen_to_str(i64 {v})");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @{raise}(i64 {s})");
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                self.gen_try(body, catch_var, catch_body, ctx, out, term)?;
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for st in body {
                    if *term {
                        break;
                    }
                    self.gen_stmt(st, ctx, out, term)?;
                }
            }
            Stmt::Yield(_) => return Err("internal: unlowered yield in llvmgen".into()),
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn gen_if(
        &mut self,
        cond: &Expr,
        then: &[Stmt],
        elifs: &[(Expr, Vec<Stmt>)],
        els: &Option<Vec<Stmt>>,
        ctx: &mut Ctx,
        out: &mut String,
        term: &mut bool,
    ) -> Result<(), String> {
        // Build a chain: cond -> then; elif... ; else. Branch-local bindings are
        // not visible in sibling arms, so each arm starts from the pre-if kind
        // environment; sharing one evolving map let a `let x = [...]` in a dead
        // `then` make an `elif`'s struct receiver look like a list (the backend
        // counterpart of P3-06, visible only with the optimizer off).
        let end = self.label("ifend");
        let base = ctx.local_kinds.clone();
        let base_types = ctx.var_types.clone();
        let mut arm_kinds: Vec<HashMap<String, RecvKind>> = Vec::new();
        let mut arm_types: Vec<HashMap<String, Type>> = Vec::new();
        let mut branches: Vec<(&Expr, &[Stmt])> = vec![(cond, then)];
        for (c, b) in elifs {
            branches.push((c, b));
        }
        let mut all_term = true;
        for (i, (c, b)) in branches.iter().enumerate() {
            if i > 0 {
                ctx.local_kinds = base.clone();
                ctx.var_types = base_types.clone();
            }
            let thenl = self.label("then");
            let nextl = self.label("next");
            let cv = self.gen_truthy(c, ctx, out)?;
            let _ = writeln!(out, "  br i1 {cv}, label %{thenl}, label %{nextl}");
            let _ = writeln!(out, "{thenl}:");
            let mut t = false;
            for st in *b {
                self.gen_stmt(st, ctx, out, &mut t)?;
                if t {
                    break;
                }
            }
            if !t {
                let _ = writeln!(out, "  br label %{end}");
                all_term = false;
                arm_kinds.push(ctx.local_kinds.clone());
                arm_types.push(ctx.var_types.clone());
            }
            let _ = writeln!(out, "{nextl}:");
        }
        // else
        ctx.local_kinds = base.clone();
        ctx.var_types = base_types.clone();
        match els {
            Some(b) => {
                let mut t = false;
                for st in b {
                    self.gen_stmt(st, ctx, out, &mut t)?;
                    if t {
                        break;
                    }
                }
                if !t {
                    let _ = writeln!(out, "  br label %{end}");
                    all_term = false;
                    arm_kinds.push(ctx.local_kinds.clone());
                    arm_types.push(ctx.var_types.clone());
                }
            }
            None => {
                let _ = writeln!(out, "  br label %{end}");
                all_term = false;
                arm_kinds.push(base);
                arm_types.push(base_types);
            }
        }
        let _ = writeln!(out, "{end}:");
        ctx.local_kinds = crate::dispatch::intersect_map(&arm_kinds);
        ctx.var_types = crate::dispatch::intersect_map(&arm_types);
        // only mark terminated if every branch + else terminated AND there is no
        // fallthrough end use - we keep `end:` labeled so emit a no-op landing.
        // Conservatively never mark terminated (end: is reachable label).
        let _ = all_term;
        let _ = term;
        Ok(())
    }

    fn gen_range(
        &mut self,
        var: &str,
        lo: &Expr,
        hi: &Expr,
        body: &[Stmt],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        // i = lo; while i < hi: var = box(i); body; i += 1
        let ci = if self.known_int(lo, ctx) {
            self.eval_int(lo, ctx, out)?
        } else {
            self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
            let lov = self.gen_expr(lo, ctx, out)?;
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_to_int(i64 {lov})");
            r
        };
        let hiu = if self.known_int(hi, ctx) {
            self.eval_int(hi, ctx, out)?
        } else {
            self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
            let hiv = self.gen_expr(hi, ctx, out)?;
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_to_int(i64 {hiv})");
            r
        };
        // counter + limit in allocas (simple, correct; LLVM promotes to regs)
        ctx.var_types.remove(var);
        let cslot = self.vreg();
        let _ = writeln!(out, "  {cslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {ci}, ptr {cslot}");
        let lslot = self.vreg();
        let _ = writeln!(out, "  {lslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {hiu}, ptr {lslot}");
        // var slot
        let vslot = match ctx.locals.get(var) {
            Some(s) => s.clone(),
            None => {
                let s = format!("%l.{}", sanitize(var));
                let _ = writeln!(out, "  {s} = alloca i64");
                ctx.locals.insert(var.into(), s.clone());
                s
            }
        };
        let top = self.label("ftop");
        let bodyl = self.label("fbody");
        let cont = self.label("fcont");
        let end = self.label("fend");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{top}:");
        let curi = self.vreg();
        let _ = writeln!(out, "  {curi} = load i64, ptr {cslot}");
        let limi = self.vreg();
        let _ = writeln!(out, "  {limi} = load i64, ptr {lslot}");
        let cmp = self.vreg();
        let _ = writeln!(out, "  {cmp} = icmp slt i64 {curi}, {limi}");
        let _ = writeln!(out, "  br i1 {cmp}, label %{bodyl}, label %{end}");
        let _ = writeln!(out, "{bodyl}:");
        // raw-int loop var: store the raw counter (curi is already a plain i64),
        // skipping the per-iteration lumen_from_int box. Boxed-context reads of
        // the var re-box on demand (gen_expr Ident).
        if ctx.raw_slots.contains(var) {
            let _ = writeln!(out, "  store i64 {curi}, ptr {vslot}");
        } else {
            let boxed = self.box_int(&curi, out);
            let _ = writeln!(out, "  store i64 {boxed}, ptr {vslot}");
        }
        // skip the GC poll when the body provably can't allocate (tight numeric loop)
        if self.stmts_alloc(body, ctx) || std::env::var("LUMEN_NO_POLLSKIP").is_ok() {
            self.gc_poll(out);
        }
        ctx.loops.push((cont.clone(), end.clone(), ctx.try_depth));
        let mut t = false;
        for st in body {
            self.gen_stmt(st, ctx, out, &mut t)?;
            if t {
                break;
            }
        }
        ctx.loops.pop();
        if !t {
            let _ = writeln!(out, "  br label %{cont}");
        }
        let _ = writeln!(out, "{cont}:");
        let cur2 = self.vreg();
        let _ = writeln!(out, "  {cur2} = load i64, ptr {cslot}");
        let inc = self.vreg();
        let _ = writeln!(out, "  {inc} = add i64 {cur2}, 1");
        let _ = writeln!(out, "  store i64 {inc}, ptr {cslot}");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{end}:");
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
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        let to_i64 = |this: &mut Self, e: &Expr, ctx: &mut Ctx, out: &mut String| -> Result<String, String> {
            if this.known_int(e, ctx) {
                this.eval_int(e, ctx, out)
            } else {
                this.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                let v = this.gen_expr(e, ctx, out)?;
                let r = this.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_to_int(i64 {v})");
                Ok(r)
            }
        };
        let ci = to_i64(self, lo, ctx, out)?;
        let hiu = to_i64(self, hi, ctx, out)?;
        let sti = to_i64(self, st, ctx, out)?;
        self.need(
            "lumen_range_step_check",
            "void @lumen_range_step_check(i64)",
        );
        let _ = writeln!(out, "  call void @lumen_range_step_check(i64 {sti})");

        ctx.var_types.remove(var);
        let cslot = self.vreg();
        let _ = writeln!(out, "  {cslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {ci}, ptr {cslot}");
        let lslot = self.vreg();
        let _ = writeln!(out, "  {lslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {hiu}, ptr {lslot}");
        let sslot = self.vreg();
        let _ = writeln!(out, "  {sslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {sti}, ptr {sslot}");
        let vslot = match ctx.locals.get(var) {
            Some(s) => s.clone(),
            None => {
                let s = format!("%l.{}", sanitize(var));
                let _ = writeln!(out, "  {s} = alloca i64");
                ctx.locals.insert(var.into(), s.clone());
                s
            }
        };
        let top = self.label("fstop");
        let bodyl = self.label("fsbody");
        let cont = self.label("fscont");
        let end = self.label("fsend");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{top}:");
        let curi = self.vreg();
        let _ = writeln!(out, "  {curi} = load i64, ptr {cslot}");
        let limi = self.vreg();
        let _ = writeln!(out, "  {limi} = load i64, ptr {lslot}");
        let stepi = self.vreg();
        let _ = writeln!(out, "  {stepi} = load i64, ptr {sslot}");
        let pos = self.vreg();
        let _ = writeln!(out, "  {pos} = icmp sgt i64 {stepi}, 0");
        let cmp_lt = self.vreg();
        let _ = writeln!(out, "  {cmp_lt} = icmp slt i64 {curi}, {limi}");
        let cmp_gt = self.vreg();
        let _ = writeln!(out, "  {cmp_gt} = icmp sgt i64 {curi}, {limi}");
        let cmp = self.vreg();
        let _ = writeln!(out, "  {cmp} = select i1 {pos}, i1 {cmp_lt}, i1 {cmp_gt}");
        let _ = writeln!(out, "  br i1 {cmp}, label %{bodyl}, label %{end}");
        let _ = writeln!(out, "{bodyl}:");
        if ctx.raw_slots.contains(var) {
            let _ = writeln!(out, "  store i64 {curi}, ptr {vslot}");
        } else {
            let boxed = self.box_int(&curi, out);
            let _ = writeln!(out, "  store i64 {boxed}, ptr {vslot}");
        }
        if self.stmts_alloc(body, ctx) || std::env::var("LUMEN_NO_POLLSKIP").is_ok() {
            self.gc_poll(out);
        }
        ctx.loops.push((cont.clone(), end.clone(), ctx.try_depth));
        let mut t = false;
        for st_node in body {
            self.gen_stmt(st_node, ctx, out, &mut t)?;
            if t {
                break;
            }
        }
        ctx.loops.pop();
        if !t {
            let _ = writeln!(out, "  br label %{cont}");
        }
        let _ = writeln!(out, "{cont}:");
        let cur2 = self.vreg();
        let _ = writeln!(out, "  {cur2} = load i64, ptr {cslot}");
        let step2 = self.vreg();
        let _ = writeln!(out, "  {step2} = load i64, ptr {sslot}");
        let inc = self.vreg();
        let _ = writeln!(out, "  {inc} = add i64 {cur2}, {step2}");
        let _ = writeln!(out, "  store i64 {inc}, ptr {cslot}");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{end}:");
        Ok(())
    }

    fn llvm_fn_attrs(&self, f: &FnDef, is_main: bool) -> String {
        let mut out = String::new();
        // Error traces: `main` keeps its frame in every build, and every
        // function does when the optimizer is off. A frame also goes missing
        // when its last call becomes a jump (see `keep_frame_across_call`).
        if is_main {
            out.push_str(" noinline \"disable-tail-calls\"=\"true\"");
        } else if f.has_attr("inline") {
            out.push_str(" alwaysinline");
        } else if f.has_attr("cold") {
            out.push_str(" cold noinline");
        } else if self.keep_frames {
            out.push_str(" noinline");
        }
        if let Some(a) = f.attr_arg("align") {
            if let Ok(n) = a.parse::<usize>() {
                if n.is_power_of_two() {
                    let _ = write!(out, " align {n}");
                }
            }
        }
        out
    }

    fn readonly_list_ident(iter: &Expr, body: &[Stmt]) -> Option<String> {
        let Expr::Ident(list_var) = iter else {
            return None;
        };
        if Self::stmts_readonly_for_list(list_var, body) {
            Some(list_var.clone())
        } else {
            None
        }
    }

    fn stmts_readonly_for_list(list_var: &str, body: &[Stmt]) -> bool {
        body.iter().all(|s| Self::stmt_readonly_for_list(list_var, s))
    }

    fn stmt_readonly_for_list(list_var: &str, s: &Stmt) -> bool {
        match s {
            Stmt::Let { name, value, .. } => {
                name != list_var && Self::expr_readonly_for_list(list_var, value)
            }
            Stmt::Assign { target, value } => {
                let lhs_ok = match target {
                    Expr::Ident(n) => n != list_var,
                    Expr::Index { obj, index } => {
                        !matches!(obj.as_ref(), Expr::Ident(n) if n == list_var)
                            && Self::expr_readonly_for_list(list_var, obj)
                            && Self::expr_readonly_for_list(list_var, index)
                    }
                    Expr::Field { obj, .. } => {
                        !matches!(obj.as_ref(), Expr::Ident(n) if n == list_var)
                            && Self::expr_readonly_for_list(list_var, obj)
                    }
                    _ => false,
                };
                lhs_ok && Self::expr_readonly_for_list(list_var, value)
            }
            Stmt::DerefAssign { .. }
            | Stmt::Try { .. }
            | Stmt::Raise(_)
            | Stmt::Unsafe(_)
            | Stmt::Defer(_)
            | Stmt::ErrDefer(_)
            | Stmt::Yield(_) => false,
            Stmt::ExprStmt(e) => Self::expr_readonly_for_list(list_var, e),
            Stmt::Return(Some(e)) => Self::expr_readonly_for_list(list_var, e),
            Stmt::Return(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => true,
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                Self::expr_readonly_for_list(list_var, cond)
                    && Self::stmts_readonly_for_list(list_var, then)
                    && elifs.iter().all(|(c, b)| {
                        Self::expr_readonly_for_list(list_var, c)
                            && Self::stmts_readonly_for_list(list_var, b)
                    })
                    && els
                        .as_ref()
                        .map(|b| Self::stmts_readonly_for_list(list_var, b))
                        .unwrap_or(true)
            }
            Stmt::While { cond, body } => {
                Self::expr_readonly_for_list(list_var, cond)
                    && Self::stmts_readonly_for_list(list_var, body)
            }
            Stmt::For { var, iter, body } => {
                var != list_var
                    && Self::expr_readonly_for_list(list_var, iter)
                    && Self::stmts_readonly_for_list(list_var, body)
            }
        }
    }

    fn is_safe_readonly_callee(callee: &Expr) -> bool {
        match callee {
            Expr::Ident(n) => matches!(
                n.as_str(),
                "len"
                    | "abs"
                    | "min"
                    | "max"
                    | "int"
                    | "float"
                    | "str"
                    | "ord"
                    | "chr"
                    | "round"
                    | "print"
                    | "assert"
                    | "is_digit"
                    | "is_alpha"
                    | "is_space"
            ),
            Expr::Field { obj, .. } => matches!(obj.as_ref(), Expr::Ident(m) if m == "math"),
            _ => false,
        }
    }

    fn expr_readonly_for_list(list_var: &str, e: &Expr) -> bool {
        match e {
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Str(_)
            | Expr::ByteStr(_)
            | Expr::Utf16Str(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Zeroed
            | Expr::Ident(_)
            | Expr::SelfExpr => true,
            Expr::Unary { expr, .. } => Self::expr_readonly_for_list(list_var, expr),
            Expr::Binary { lhs, rhs, .. } | Expr::Range { lo: lhs, hi: rhs } => {
                Self::expr_readonly_for_list(list_var, lhs)
                    && Self::expr_readonly_for_list(list_var, rhs)
            }
            Expr::Index { obj, index } => {
                Self::expr_readonly_for_list(list_var, obj)
                    && Self::expr_readonly_for_list(list_var, index)
            }
            Expr::Call { callee, args } => {
                Self::is_safe_readonly_callee(callee)
                    && args
                        .iter()
                        .all(|a| Self::expr_readonly_for_list(list_var, a))
            }
            Expr::Method { obj, name, args } => {
                let on_target = matches!(obj.as_ref(), Expr::Ident(n) if n == list_var);
                if name == "len"
                    || (!on_target
                        && !matches!(
                            name.as_str(),
                            "push" | "pop" | "insert" | "remove" | "sort" | "reverse"
                        ))
                {
                    let allow_builtin_module =
                        matches!(obj.as_ref(), Expr::Ident(m) if m == "math");
                    if on_target || allow_builtin_module {
                        args.iter()
                            .all(|a| Self::expr_readonly_for_list(list_var, a))
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            Expr::IfElse { cond, then, els } => {
                Self::expr_readonly_for_list(list_var, cond)
                    && Self::expr_readonly_for_list(list_var, then)
                    && Self::expr_readonly_for_list(list_var, els)
            }
            Expr::FStr(parts) => parts.iter().all(|p| match p {
                FStrPart::Lit(_) => true,
                FStrPart::Expr(x) => Self::expr_readonly_for_list(list_var, x),
            }),
            _ => false,
        }
    }

    fn gen_forlist(
        &mut self,
        var: &str,
        iter: &Expr,
        body: &[Stmt],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        let fast_readonly = Self::readonly_list_ident(iter, body).is_some()
            && std::env::var("LUMEN_NO_FAST_ITER").is_err();

        if fast_readonly {
            self.need("lumen_iter_prep", "i64 @lumen_iter_prep(i64)");
            self.need("lumen_len", "i64 @lumen_len(i64)");
            self.need("lumen_list_len_fast", "i64 @lumen_list_len_fast(i64)");
            self.need("lumen_list_items_ptr", "ptr @lumen_list_items_ptr(i64)");

            let it = self.gen_expr(iter, ctx, out)?;
            let flen = self.vreg();
            let _ = writeln!(out, "  {flen} = call i64 @lumen_list_len_fast(i64 {it})");
            let is_lst = self.vreg();
            let _ = writeln!(out, "  {is_lst} = icmp sge i64 {flen}, 0");

            let fast_prep = self.label("fprep");
            let slow_prep = self.label("sprep");
            let prep_join = self.label("pjoin");
            let _ = writeln!(out, "  br i1 {is_lst}, label %{fast_prep}, label %{slow_prep}");

            // The loop below reads elements through the raw items pointer
            // only, so after this point LLVM treats the list value itself as
            // dead and may keep it in no register or stack slot. The
            // conservative GC would then free the list (and its items) at a
            // safepoint inside the loop. A volatile store into a stack slot
            // keeps a NaN-boxed reference visible to the stack scan for the
            // whole loop. The slow path's prepared copy has no other owner
            // at all, so it is pinned the same way.
            let keep = self.vreg();
            let _ = writeln!(out, "  {keep} = alloca i64");

            let _ = writeln!(out, "{fast_prep}:");
            let _ = writeln!(out, "  store volatile i64 {it}, ptr {keep}");
            let fptr = self.vreg();
            let _ = writeln!(out, "  {fptr} = call ptr @lumen_list_items_ptr(i64 {it})");
            let _ = writeln!(out, "  br label %{prep_join}");

            let _ = writeln!(out, "{slow_prep}:");
            let slst = self.vreg();
            let _ = writeln!(out, "  {slst} = call i64 @lumen_iter_prep(i64 {it})");
            let _ = writeln!(out, "  store volatile i64 {slst}, ptr {keep}");
            let slen = self.vreg();
            let _ = writeln!(out, "  {slen} = call i64 @lumen_len(i64 {slst})");
            let sptr = self.vreg();
            let _ = writeln!(out, "  {sptr} = call ptr @lumen_list_items_ptr(i64 {slst})");
            let _ = writeln!(out, "  br label %{prep_join}");

            let _ = writeln!(out, "{prep_join}:");
            let data_ptr = self.vreg();
            let _ = writeln!(
                out,
                "  {data_ptr} = phi ptr [ {fptr}, %{fast_prep} ], [ {sptr}, %{slow_prep} ]"
            );
            let total_len = self.vreg();
            let _ = writeln!(
                out,
                "  {total_len} = phi i64 [ {flen}, %{fast_prep} ], [ {slen}, %{slow_prep} ]"
            );

            let islot = self.vreg();
            let _ = writeln!(out, "  {islot} = alloca i64");
            let _ = writeln!(out, "  store i64 0, ptr {islot}");
            ctx.var_types.remove(var);
            let vslot = match ctx.locals.get(var) {
                Some(s) => s.clone(),
                None => {
                    let s = format!("%l.{}", sanitize(var));
                    let _ = writeln!(out, "  {s} = alloca i64");
                    ctx.locals.insert(var.into(), s.clone());
                    s
                }
            };
            let top = self.label("ltop");
            let bodyl = self.label("lbody");
            let cont = self.label("lcont");
            let end = self.label("lend");
            let _ = writeln!(out, "  br label %{top}");
            let _ = writeln!(out, "{top}:");
            let i = self.vreg();
            let _ = writeln!(out, "  {i} = load i64, ptr {islot}");
            let cmp = self.vreg();
            let _ = writeln!(out, "  {cmp} = icmp slt i64 {i}, {total_len}");
            let _ = writeln!(out, "  br i1 {cmp}, label %{bodyl}, label %{end}");
            let _ = writeln!(out, "{bodyl}:");
            let ep = self.vreg();
            let _ = writeln!(out, "  {ep} = getelementptr i64, ptr {data_ptr}, i64 {i}");
            let el = self.vreg();
            let _ = writeln!(out, "  {el} = load i64, ptr {ep}");
            if ctx.raw_slots.contains(var) {
                let u = self.unbox_int(&el, out);
                let _ = writeln!(out, "  store i64 {u}, ptr {vslot}");
            } else {
                let _ = writeln!(out, "  store i64 {el}, ptr {vslot}");
            }
            if self.stmts_alloc(body, ctx) || std::env::var("LUMEN_NO_POLLSKIP").is_ok() {
                self.gc_poll(out);
            }
            ctx.loops.push((cont.clone(), end.clone(), ctx.try_depth));
            let mut t = false;
            for st in body {
                self.gen_stmt(st, ctx, out, &mut t)?;
                if t {
                    break;
                }
            }
            ctx.loops.pop();
            if !t {
                let _ = writeln!(out, "  br label %{cont}");
            }
            let _ = writeln!(out, "{cont}:");
            let i2 = self.vreg();
            let _ = writeln!(out, "  {i2} = load i64, ptr {islot}");
            let inc = self.vreg();
            let _ = writeln!(out, "  {inc} = add i64 {i2}, 1");
            let _ = writeln!(out, "  store i64 {inc}, ptr {islot}");
            let _ = writeln!(out, "  br label %{top}");
            let _ = writeln!(out, "{end}:");
            return Ok(());
        }

        self.need("lumen_iter_start", "i64 @lumen_iter_start(i64)");
        self.need("lumen_iter_next", "i64 @lumen_iter_next(i64, ptr, ptr)");
        let it = self.gen_expr(iter, ctx, out)?;
        let lst = self.vreg();
        let _ = writeln!(out, "  {lst} = call i64 @lumen_iter_start(i64 {it})");
        let lslot = self.vreg();
        let _ = writeln!(out, "  {lslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {lst}, ptr {lslot}");
        let islot = self.vreg();
        let _ = writeln!(out, "  {islot} = alloca i64");
        let _ = writeln!(out, "  store i64 0, ptr {islot}");
        let elslot = self.vreg();
        let _ = writeln!(out, "  {elslot} = alloca i64");
        ctx.var_types.remove(var);
        let vslot = match ctx.locals.get(var) {
            Some(s) => s.clone(),
            None => {
                let s = format!("%l.{}", sanitize(var));
                let _ = writeln!(out, "  {s} = alloca i64");
                ctx.locals.insert(var.into(), s.clone());
                s
            }
        };
        let top = self.label("ltop");
        let bodyl = self.label("lbody");
        let cont = self.label("lcont");
        let end = self.label("lend");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{top}:");
        let l2 = self.vreg();
        let _ = writeln!(out, "  {l2} = load i64, ptr {lslot}");
        let ok = self.vreg();
        let _ = writeln!(
            out,
            "  {ok} = call i64 @lumen_iter_next(i64 {l2}, ptr {islot}, ptr {elslot})"
        );
        let cmp = self.vreg();
        let _ = writeln!(out, "  {cmp} = icmp ne i64 {ok}, 0");
        let _ = writeln!(out, "  br i1 {cmp}, label %{bodyl}, label %{end}");
        let _ = writeln!(out, "{bodyl}:");
        let el = self.vreg();
        let _ = writeln!(out, "  {el} = load i64, ptr {elslot}");
        // raw-int loop var: the element is a NaN-boxed int; unbox before storing
        // so the slot holds a plain i64 consistent with raw_slots reads.
        if ctx.raw_slots.contains(var) {
            let u = self.unbox_int(&el, out);
            let _ = writeln!(out, "  store i64 {u}, ptr {vslot}");
        } else {
            let _ = writeln!(out, "  store i64 {el}, ptr {vslot}");
        }
        if self.stmts_alloc(body, ctx) || std::env::var("LUMEN_NO_POLLSKIP").is_ok() {
            self.gc_poll(out);
        }
        ctx.loops.push((cont.clone(), end.clone(), ctx.try_depth));
        let mut t = false;
        for st in body {
            self.gen_stmt(st, ctx, out, &mut t)?;
            if t {
                break;
            }
        }
        ctx.loops.pop();
        if !t {
            let _ = writeln!(out, "  br label %{cont}");
        }
        let _ = writeln!(out, "{cont}:");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{end}:");
        Ok(())
    }

    fn gen_try(
        &mut self,
        body: &[Stmt],
        catch_var: &str,
        catch_body: &[Stmt],
        ctx: &mut Ctx,
        out: &mut String,
        _term: &mut bool,
    ) -> Result<(), String> {
        // mirror asm: buf = lumen_try_push(); r = lumen_setjmp(buf); if r: catch
        // else body + pop. lumen_setjmp is a custom naked setjmp, so it MUST be
        // marked returns_twice or LLVM will move code illegally across it. All
        // locals live in allocas (and we reload on every read), so values stay
        // valid after the longjmp lands in the catch block.
        let (push, caught) = if crate::desugar::is_cleanup_var(catch_var) {
            ("lumen_try_push_cleanup", "lumen_cleanup_msg")
        } else {
            ("lumen_try_push", "lumen_caught_msg")
        };
        self.need(push, &format!("ptr @{push}()"));
        self.need("lumen_try_pop", "void @lumen_try_pop()");
        self.need("lumen_setjmp", "i32 @lumen_setjmp(ptr) returns_twice");
        self.need(caught, &format!("i64 @{caught}()"));
        let catchl = self.label("catch");
        let bodyl = self.label("trybody");
        let end = self.label("tryend");
        let buf = self.vreg();
        let _ = writeln!(out, "  {buf} = call ptr @{push}()");
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = call i32 @lumen_setjmp(ptr {buf})");
        let nz = self.vreg();
        let _ = writeln!(out, "  {nz} = icmp ne i32 {r}, 0");
        let _ = writeln!(out, "  br i1 {nz}, label %{catchl}, label %{bodyl}");
        // body path
        let _ = writeln!(out, "{bodyl}:");
        let outer_try_depth = ctx.try_depth;
        let pre_try_kinds = ctx.local_kinds.clone();
        let pre_try_types = ctx.var_types.clone();
        ctx.try_depth += 1;
        let mut t = false;
        for st in body {
            self.gen_stmt(st, ctx, out, &mut t)?;
            if t {
                break;
            }
        }
        ctx.try_depth = outer_try_depth;
        let after_body_kinds = ctx.local_kinds.clone();
        let after_body_types = ctx.var_types.clone();
        if !t {
            let _ = writeln!(out, "  call void @lumen_try_pop()");
            let _ = writeln!(out, "  br label %{end}");
        }
        // catch path: bind msg, run catch body
        let _ = pre_try_kinds;
        ctx.local_kinds.clear();
        ctx.var_types = pre_try_types;
        ctx.var_types.remove(catch_var);
        let _ = writeln!(out, "{catchl}:");
        self.need("lumen_try_unwind_arena", "void @lumen_try_unwind_arena()");
        let _ = writeln!(out, "  call void @lumen_try_unwind_arena()");
        let msg = self.vreg();
        let _ = writeln!(out, "  {msg} = call i64 @{caught}()");
        let slot = match ctx.locals.get(catch_var) {
            Some(s) => s.clone(),
            None => {
                let s = format!("%l.{}", sanitize(catch_var));
                let _ = writeln!(out, "  {s} = alloca i64");
                ctx.locals.insert(catch_var.into(), s.clone());
                s
            }
        };
        let _ = writeln!(out, "  store i64 {msg}, ptr {slot}");
        let mut t2 = false;
        for st in catch_body {
            self.gen_stmt(st, ctx, out, &mut t2)?;
            if t2 {
                break;
            }
        }
        let after_catch_kinds = ctx.local_kinds.clone();
        let after_catch_types = ctx.var_types.clone();
        if !t2 {
            let _ = writeln!(out, "  br label %{end}");
        }
        let _ = writeln!(out, "{end}:");
        let mut exit_kinds = Vec::new();
        let mut exit_types = Vec::new();
        if !t {
            exit_kinds.push(after_body_kinds);
            exit_types.push(after_body_types);
        }
        if !t2 {
            exit_kinds.push(after_catch_kinds);
            exit_types.push(after_catch_types);
        }
        ctx.local_kinds = crate::dispatch::intersect_map(&exit_kinds);
        ctx.var_types = crate::dispatch::intersect_map(&exit_types);
        Ok(())
    }

    // assignment target: ident | index | field
    fn gen_assign(
        &mut self,
        target: &Expr,
        v: &str,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<(), String> {
        match target {
            Expr::Ident(n) => {
                if let Some(slot) = ctx.locals.get(n) {
                    let _ = writeln!(out, "  store i64 {v}, ptr {slot}");
                } else if let Some(sym) = self.value_static_sym(n) {
                    let _ = writeln!(out, "  store i64 {v}, ptr @{sym}, align 8");
                } else if let Some((sym, _, nty)) = self.statics.get(n).cloned() {
                    use crate::llvm_nogc::NativeTy;
                    if nty.is_aggregate() {
                        return Err(format!("cannot assign scalar value to static aggregate '{n}'"));
                    }
                    let align = nty.align(&self.cabi);
                    match nty {
                        NativeTy::F16 => {
                            self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                            let d = self.vreg();
                            let f = self.vreg();
                            let h = self.vreg();
                            let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                            let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                            let _ = writeln!(out, "  {h} = fptrunc float {f} to half");
                            let _ = writeln!(out, "  store half {h}, ptr @{sym}, align {align}");
                        }
                        NativeTy::Bf16 => {
                            self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                            self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                            let d = self.vreg();
                            let f = self.vreg();
                            let u = self.vreg();
                            let h = self.vreg();
                            let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                            let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                            let _ = writeln!(out, "  {u} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                            let _ = writeln!(out, "  {h} = bitcast i16 {u} to bfloat");
                            let _ = writeln!(out, "  store bfloat {h}, ptr @{sym}, align {align}");
                        }
                        NativeTy::F32 => {
                            self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                            let d = self.vreg();
                            let f = self.vreg();
                            let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                            let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                            let _ = writeln!(out, "  store float {f}, ptr @{sym}, align {align}");
                        }
                        NativeTy::F64 => {
                            self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                            let d = self.vreg();
                            let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                            let _ = writeln!(out, "  store double {d}, ptr @{sym}, align {align}");
                        }
                        NativeTy::Bool => {
                            self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                            let t = self.vreg();
                            let b = self.vreg();
                            let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {v})");
                            let _ = writeln!(out, "  {b} = icmp ne i32 {t}, 0");
                            let _ = writeln!(out, "  store i1 {b}, ptr @{sym}, align {align}");
                        }
                        NativeTy::Ptr(_) | NativeTy::FnPtr => {
                            self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                            let raw = self.vreg();
                            let p = self.vreg();
                            let _ = writeln!(out, "  {raw} = call i64 @lumen_to_int(i64 {v})");
                            let _ = writeln!(out, "  {p} = inttoptr i64 {raw} to ptr");
                            let _ = writeln!(out, "  store ptr {p}, ptr @{sym}, align {align}");
                        }
                        _ => {
                            self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                            let raw = self.vreg();
                            let _ = writeln!(out, "  {raw} = call i64 @lumen_to_int(i64 {v})");
                            let w = nty.bit_width();
                            if w > 0 && w < 64 {
                                let t = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to {}", nty.llty());
                                let _ = writeln!(
                                    out,
                                    "  store {} {t}, ptr @{sym}, align {align}",
                                    nty.llty()
                                );
                            } else {
                                let _ = writeln!(out, "  store i64 {raw}, ptr @{sym}, align {align}");
                            }
                        }
                    }
                } else {
                    let s = format!("%l.{}", sanitize(n));
                    let _ = writeln!(out, "  {s} = alloca i64");
                    ctx.locals.insert(n.clone(), s.clone());
                    let _ = writeln!(out, "  store i64 {v}, ptr {s}");
                }
            }
            Expr::Index { obj, index } => {
                if let Some(acc) = crate::cabi::resolve_access(target, &self.cabi, &ctx.var_types)? {
                    return self.gen_caccess_write(target, &acc, v, ctx, out);
                }
                if !ctx.has_try
                    && std::env::var("LUMEN_NO_LISTFAST").is_err()
                    && matches!(&**obj, Expr::Ident(n) if self.info.is_ilist(&ctx.func, n) || self.info.is_flist(&ctx.func, n))
                    && self.known_int(index, ctx)
                {
                    let o = self.gen_expr(obj, ctx, out)?;
                    let i = self.eval_int(index, ctx, out)?;
                    let p = self.vreg();
                    let _ = writeln!(out, "  {p} = and i64 {o}, 281474976710655");
                    let lp0 = self.vreg();
                    let _ = writeln!(out, "  {lp0} = inttoptr i64 {p} to ptr");
                    let lp = self.vreg();
                    let _ = writeln!(out, "  {lp} = getelementptr i8, ptr {lp0}, i64 16");
                    let len = self.vreg();
                    let _ = writeln!(out, "  {len} = load i64, ptr {lp}");
                    let oob = self.vreg();
                    let _ = writeln!(out, "  {oob} = icmp uge i64 {i}, {len}");
                    let slow = self.label("lset_slow");
                    let fast = self.label("lset_fast");
                    let end = self.label("lset_end");
                    let _ = writeln!(out, "  br i1 {oob}, label %{slow}, label %{fast}");
                    let _ = writeln!(out, "{fast}:");
                    let ip = self.vreg();
                    let _ = writeln!(out, "  {ip} = getelementptr i8, ptr {lp0}, i64 32");
                    let items = self.vreg();
                    let _ = writeln!(out, "  {items} = load ptr, ptr {ip}");
                    let ep = self.vreg();
                    let _ = writeln!(out, "  {ep} = getelementptr i64, ptr {items}, i64 {i}");
                    let _ = writeln!(out, "  store i64 {v}, ptr {ep}");
                    let _ = writeln!(out, "  br label %{end}");
                    let _ = writeln!(out, "{slow}:");
                    self.need("lumen_index_set", "void @lumen_index_set(i64, i64, i64)");
                    let ib = self.box_int(&i, out);
                    let _ = writeln!(
                        out,
                        "  call void @lumen_index_set(i64 {o}, i64 {ib}, i64 {v})"
                    );
                    let _ = writeln!(out, "  br label %{end}");
                    let _ = writeln!(out, "{end}:");
                    return Ok(());
                }
                if self.infer_recv_kind(obj, ctx) == Some(RecvKind::Map) {
                    self.need("lumen_map_set", "void @lumen_map_set(i64, i64, i64)");
                    let o = self.gen_expr(obj, ctx, out)?;
                    let k = self.gen_expr(index, ctx, out)?;
                    let _ = writeln!(
                        out,
                        "  call void @lumen_map_set(i64 {o}, i64 {k}, i64 {v})"
                    );
                    return Ok(());
                }
                self.need("lumen_index_set", "void @lumen_index_set(i64, i64, i64)");
                let o = self.gen_expr(obj, ctx, out)?;
                let k = self.gen_expr(index, ctx, out)?;
                let _ = writeln!(
                    out,
                    "  call void @lumen_index_set(i64 {o}, i64 {k}, i64 {v})"
                );
            }
            Expr::Field { obj, name } => {
                if let Some(acc) = crate::cabi::resolve_access(target, &self.cabi, &ctx.var_types)? {
                    return self.gen_caccess_write(target, &acc, v, ctx, out);
                }
                let o = self.gen_expr(obj, ctx, out)?;
                let nm = self.add_str(name);
                let p = self.vreg();
                let _ = writeln!(out, "  {p} = {nm}");
                let hint = self.field_hint(name);
                if hint >= 0 {
                    self.need("lumen_struct_set_at", "void @lumen_struct_set_at(i64, ptr, i64, i64)");
                    let _ = writeln!(
                        out,
                        "  call void @lumen_struct_set_at(i64 {o}, ptr {p}, i64 {hint}, i64 {v})"
                    );
                } else {
                    self.need("lumen_struct_set", "void @lumen_struct_set(i64, ptr, i64)");
                    let _ = writeln!(
                        out,
                        "  call void @lumen_struct_set(i64 {o}, ptr {p}, i64 {v})"
                    );
                }
            }
            _ => return Err("invalid assignment target".into()),
        }
        Ok(())
    }

    // GC safepoint: if allocs_since_gc >= 512 call collect. Roots: the MVP keeps
    // all live values in allocas, so the conservative C-stack scan still sees
    // them (the allocas live in this frame). Precise shadow-stack is the next
    // step (plan doc 03); this is correct because nothing is kept only in a
    // register across the call - allocas are memory.
    // Conservative: can running these stmts allocate heap (bump allocs_since_gc)?
    // Only heap objects (str/list/map/struct/closure) and calls allocate; unboxed
    // int/float arithmetic does not. Used to skip the GC poll in tight numeric
    // loops. Defaults to TRUE for anything uncertain (safe: an extra poll is fine).
    fn stmts_alloc(&self, body: &[Stmt], ctx: &Ctx) -> bool {
        body.iter().any(|s| self.stmt_allocs(s, ctx))
    }
    fn stmt_allocs(&self, s: &Stmt, ctx: &Ctx) -> bool {
        match s {
            Stmt::SrcLine(_) | Stmt::Break | Stmt::Continue => false,
            Stmt::Let { value, .. } => self.expr_allocs(value, ctx),
            Stmt::Assign { value, .. } => self.expr_allocs(value, ctx),
            Stmt::DerefAssign { ptr, value } => {
                self.expr_allocs(ptr, ctx) || self.expr_allocs(value, ctx)
            }
            Stmt::ExprStmt(e) => self.expr_allocs(e, ctx),
            Stmt::Return(Some(e)) => self.expr_allocs(e, ctx),
            Stmt::Return(None) => false,
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.expr_allocs(cond, ctx)
                    || self.stmts_alloc(then, ctx)
                    || elifs
                        .iter()
                        .any(|(c, b)| self.expr_allocs(c, ctx) || self.stmts_alloc(b, ctx))
                    || els.as_ref().is_some_and(|b| self.stmts_alloc(b, ctx))
            }
            // nested loops/try: assume they may allocate (keep their own polls)
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                self.stmts_alloc(body, ctx)
            }
            _ => true,
        }
    }
    fn expr_allocs(&self, e: &Expr, ctx: &Ctx) -> bool {
        match e {
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Ident(_)
            | Expr::SelfExpr
            | Expr::SizeOf(_)
            | Expr::AlignOf(_)
            | Expr::OffsetOf { .. } => false,
            Expr::Unary { expr, .. } | Expr::Deref(expr) => self.expr_allocs(expr, ctx),
            Expr::Method { obj, args, .. }
                if matches!(&**obj, Expr::Ident(m) if m == "mem") =>
            {
                args.iter().any(|a| self.expr_allocs(a, ctx))
            }
            Expr::Binary { lhs, rhs, .. } => {
                // proven-numeric binops compute unboxed (no alloc); otherwise the
                // boxed path could be a string concat etc. -> assume it allocates.
                let numeric = (self.known_int(lhs, ctx) && self.known_int(rhs, ctx))
                    || (self.known_float(lhs, ctx) && self.known_float(rhs, ctx));
                !numeric || self.expr_allocs(lhs, ctx) || self.expr_allocs(rhs, ctx)
            }
            Expr::Index { obj, index } => {
                self.expr_allocs(obj, ctx) || self.expr_allocs(index, ctx)
            }
            Expr::Field { obj, .. } => self.expr_allocs(obj, ctx),
            // literals that build heap objects, calls, comprehensions, closures
            _ => true,
        }
    }

    fn gc_poll(&mut self, out: &mut String) {
        self.need("lumen_gc_collect", "void @lumen_gc_collect()");
        if self.declared.insert("@lumen_allocs_since_gc".into()) {
            self.decls
                .push_str("@lumen_allocs_since_gc = external global i64\n");
        }
        let c = self.vreg();
        let _ = writeln!(out, "  {c} = load i64, ptr @lumen_allocs_since_gc");
        let hit = self.vreg();
        let _ = writeln!(out, "  {hit} = icmp sge i64 {c}, 512");
        let g = self.label("gc");
        let sk = self.label("gcskip");
        let _ = writeln!(out, "  br i1 {hit}, label %{g}, label %{sk}");
        let _ = writeln!(out, "{g}:");
        let _ = writeln!(out, "  call void @lumen_gc_collect()");
        let _ = writeln!(out, "  br label %{sk}");
        let _ = writeln!(out, "{sk}:");
    }

    // ---- expressions: every result is an i64 ssa value ----
    fn gen_expr(&mut self, e: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
        match e {
            Expr::Int(n) => {
                if (-(1i64 << 47)..(1i64 << 47)).contains(n) {
                    let bits = ((*n as u64) & 0x0000_FFFF_FFFF_FFFF) | 0x7FF9_0000_0000_0000;
                    Ok(bits.to_string())
                } else {
                    self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {n})");
                    Ok(r)
                }
            }
            Expr::Float(f) => {
                if f.is_nan() {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    let r = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {r} = call i64 @lumen_from_double(double {})",
                        fmt_double(*f)
                    );
                    Ok(r)
                } else {
                    Ok(f.to_bits().to_string())
                }
            }
            Expr::Bool(b) => Ok(if *b {
                "9221683186994511873".into()
            } else {
                "9221683186994511872".into()
            }),
            Expr::Nil => Ok("9221964661971222528".into()),
            Expr::Str(s) => Ok(self.emit_str_lit(s, out)),
            Expr::FStr(parts) => self.gen_fstring(parts, ctx, out),
            Expr::Ident(n) => {
                if let Some(slot) = ctx.locals.get(n) {
                    let slot = slot.clone();
                    if ctx.raw_fslots.contains(n) {
                        let rv = self.vreg();
                        let _ = writeln!(out, "  {rv} = load double, ptr {slot}");
                        return Ok(self.box_float(&rv, out));
                    }
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
                    // raw-int slot holds a plain i64; a boxed-context read must
                    // re-box it into a NaN-boxed LumenVal.
                    if ctx.raw_slots.contains(n) {
                        Ok(self.box_int(&r, out))
                    } else {
                        Ok(r)
                    }
                } else if let Some(sym) = self.value_static_sym(n) {
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = load i64, ptr @{sym}, align 8");
                    Ok(r)
                } else if let Some((sym, _, nty)) = self.statics.get(n).cloned() {
                    use crate::llvm_nogc::NativeTy;
                    let align = nty.align(&self.cabi);
                    match nty {
                        NativeTy::Struct(_) | NativeTy::Array(_, _) => {
                            self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                            let pi = self.vreg();
                            let b = self.vreg();
                            let _ = writeln!(out, "  {pi} = ptrtoint ptr @{sym} to i64");
                            let _ = writeln!(out, "  {b} = call i64 @lumen_from_int(i64 {pi})");
                            Ok(b)
                        }
                        NativeTy::Ptr(_) | NativeTy::FnPtr => {
                            self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                            let pv = self.vreg();
                            let pi = self.vreg();
                            let b = self.vreg();
                            let _ = writeln!(out, "  {pv} = load ptr, ptr @{sym}, align {align}");
                            let _ = writeln!(out, "  {pi} = ptrtoint ptr {pv} to i64");
                            let _ = writeln!(out, "  {b} = call i64 @lumen_from_int(i64 {pi})");
                            Ok(b)
                        }
                        NativeTy::F16 | NativeTy::Bf16 => {
                            let ht = nty.llty();
                            let hv = self.vreg();
                            let d = self.vreg();
                            let _ = writeln!(out, "  {hv} = load {ht}, ptr @{sym}, align {align}");
                            let _ = writeln!(out, "  {d} = fpext {ht} {hv} to double");
                            Ok(self.box_float(&d, out))
                        }
                        NativeTy::F32 => {
                            self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                            let fv = self.vreg();
                            let d = self.vreg();
                            let _ = writeln!(out, "  {fv} = load float, ptr @{sym}, align {align}");
                            let _ = writeln!(out, "  {d} = fpext float {fv} to double");
                            Ok(self.box_float(&d, out))
                        }
                        NativeTy::F64 => {
                            let d = self.vreg();
                            let _ = writeln!(out, "  {d} = load double, ptr @{sym}, align {align}");
                            Ok(self.box_float(&d, out))
                        }
                        NativeTy::Bool => {
                            let bv = self.vreg();
                            let _ = writeln!(out, "  {bv} = load i1, ptr @{sym}, align {align}");
                            Ok(self.box_bool(&bv, out))
                        }
                        _ => {
                            let lv = self.vreg();
                            let _ = writeln!(
                                out,
                                "  {lv} = load {}, ptr @{sym}, align {align}",
                                nty.llty()
                            );
                            let w = nty.bit_width();
                            let i64v = if w > 0 && w < 64 {
                                let ext = if nty.is_unsigned() { "zext" } else { "sext" };
                                let ev = self.vreg();
                                let _ = writeln!(
                                    out,
                                    "  {ev} = {ext} {} {lv} to i64",
                                    nty.llty()
                                );
                                ev
                            } else {
                                lv
                            };
                            Ok(self.box_int(&i64v, out))
                        }
                    }
                } else if self.fns.contains_key(n) {
                    // bare function reference -> closure with 0 captures
                    self.gen_closure(n, &[], ctx, out)
                } else {
                    Err(format!("undefined name '{n}'"))
                }
            }
            Expr::SelfExpr => {
                let slot = ctx.self_slot.clone().ok_or("self outside method")?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
                Ok(r)
            }
            Expr::Unary { op, expr } => {
                if matches!(op, UnOp::BitNot)
                    && !ctx.has_try
                    && !unbox_off()
                    && self.known_int(expr, ctx)
                {
                    let a = self.eval_int(expr, ctx, out)?;
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = xor i64 {a}, -1");
                    return Ok(self.box_int(&r, out));
                }
                let v = self.gen_expr(expr, ctx, out)?;
                match op {
                    UnOp::Neg => {
                        self.need("lumen_neg", "i64 @lumen_neg(i64)");
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = call i64 @lumen_neg(i64 {v})");
                        Ok(r)
                    }
                    UnOp::BitNot => {
                        self.need("lumen_bitnot", "i64 @lumen_bitnot(i64)");
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = call i64 @lumen_bitnot(i64 {v})");
                        Ok(r)
                    }
                    UnOp::Not => {
                        self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                        let t = self.vreg();
                        let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {v})");
                        let z = self.vreg();
                        let _ = writeln!(out, "  {z} = icmp eq i32 {t}, 0");
                        Ok(self.box_bool(&z, out))
                    }
                }
            }
            Expr::Binary { op, lhs, rhs } => self.gen_binary(*op, lhs, rhs, ctx, out),
            Expr::IfElse { cond, then, els } => {
                // value-producing ternary via a slot + branches
                let slot = self.vreg();
                let _ = writeln!(out, "  {slot} = alloca i64");
                let c = self.gen_truthy(cond, ctx, out)?;
                let tl = self.label("tern_t");
                let fl = self.label("tern_f");
                let end = self.label("tern_e");
                let _ = writeln!(out, "  br i1 {c}, label %{tl}, label %{fl}");
                let _ = writeln!(out, "{tl}:");
                let tv = self.gen_expr(then, ctx, out)?;
                let _ = writeln!(out, "  store i64 {tv}, ptr {slot}");
                let _ = writeln!(out, "  br label %{end}");
                let _ = writeln!(out, "{fl}:");
                let fv = self.gen_expr(els, ctx, out)?;
                let _ = writeln!(out, "  store i64 {fv}, ptr {slot}");
                let _ = writeln!(out, "  br label %{end}");
                let _ = writeln!(out, "{end}:");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
                Ok(r)
            }
            Expr::List(xs) => {
                // arena-allocate when this is the initializer of a non-escaping
                // local. Clear arena_now first so element sub-expressions (which
                // may themselves allocate) stay on the heap.
                let arena = ctx.arena_now;
                ctx.arena_now = false;
                let ctor = if arena {
                    "lumen_list_new_arena"
                } else {
                    "lumen_list_new"
                };
                self.need(ctor, &format!("i64 @{ctor}(i64)"));
                self.need("lumen_list_push", "void @lumen_list_push(i64, i64)");
                let lst = self.vreg();
                let _ = writeln!(out, "  {lst} = call i64 @{ctor}(i64 {})", xs.len());
                let lslot = self.vreg();
                let _ = writeln!(out, "  {lslot} = alloca i64");
                let _ = writeln!(out, "  store i64 {lst}, ptr {lslot}");
                for x in xs {
                    let v = self.gen_expr(x, ctx, out)?;
                    let l = self.vreg();
                    let _ = writeln!(out, "  {l} = load i64, ptr {lslot}");
                    let _ = writeln!(out, "  call void @lumen_list_push(i64 {l}, i64 {v})");
                }
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load i64, ptr {lslot}");
                Ok(r)
            }
            Expr::Map(kvs) => {
                let arena = ctx.arena_now;
                ctx.arena_now = false;
                let ctor = if arena {
                    "lumen_map_new_arena"
                } else {
                    "lumen_map_new"
                };
                self.need(ctor, &format!("i64 @{ctor}()"));
                self.need("lumen_map_set", "void @lumen_map_set(i64, i64, i64)");
                let m = self.vreg();
                let _ = writeln!(out, "  {m} = call i64 @{ctor}()");
                let mslot = self.vreg();
                let _ = writeln!(out, "  {mslot} = alloca i64");
                let _ = writeln!(out, "  store i64 {m}, ptr {mslot}");
                for (k, val) in kvs {
                    let kv = self.gen_expr(k, ctx, out)?;
                    let vv = self.gen_expr(val, ctx, out)?;
                    let mm = self.vreg();
                    let _ = writeln!(out, "  {mm} = load i64, ptr {mslot}");
                    let _ = writeln!(
                        out,
                        "  call void @lumen_map_set(i64 {mm}, i64 {kv}, i64 {vv})"
                    );
                }
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load i64, ptr {mslot}");
                Ok(r)
            }
            Expr::Index { obj, index } => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)? {
                    return self.gen_caccess_read(e, &acc, ctx, out);
                }
                if self.infer_recv_kind(obj, ctx) == Some(RecvKind::Map) {
                    self.need(
                        "lumen_map_index_get",
                        "i64 @lumen_map_index_get(i64, i64)",
                    );
                    let o = self.gen_expr(obj, ctx, out)?;
                    let k = self.gen_expr(index, ctx, out)?;
                    let r = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {r} = call i64 @lumen_map_index_get(i64 {o}, i64 {k})"
                    );
                    return Ok(r);
                }
                self.need("lumen_index_get", "i64 @lumen_index_get(i64, i64)");
                let o = self.gen_expr(obj, ctx, out)?;
                let k = self.gen_expr(index, ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_index_get(i64 {o}, i64 {k})");
                Ok(r)
            }
            Expr::Slice { obj, lo, hi } => {
                self.need("lumen_slice", "i64 @lumen_slice(i64, i64, i64)");
                self.need("lumen_nil", "i64 @lumen_nil()");
                let o = self.gen_expr(obj, ctx, out)?;
                let lov = match lo {
                    Some(e) => self.gen_expr(e, ctx, out)?,
                    None => {
                        let n = self.vreg();
                        let _ = writeln!(out, "  {n} = call i64 @lumen_nil()");
                        n
                    }
                };
                let hiv = match hi {
                    Some(e) => self.gen_expr(e, ctx, out)?,
                    None => {
                        let n = self.vreg();
                        let _ = writeln!(out, "  {n} = call i64 @lumen_nil()");
                        n
                    }
                };
                let r = self.vreg();
                let _ = writeln!(
                    out,
                    "  {r} = call i64 @lumen_slice(i64 {o}, i64 {lov}, i64 {hiv})"
                );
                Ok(r)
            }
            Expr::Range { lo, hi } => {
                // range as a value -> build a list [lo, lo+1, .., hi-1]
                self.gen_rangelist(lo, hi, ctx, out)
            }
            Expr::Field { obj, name } => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)? {
                    return self.gen_caccess_read(e, &acc, ctx, out);
                }
                if let Some(msg) = crate::cabi::field_on_extern_struct_call(e, &self.struct_sources, &self.cabi) {
                    return Err(format!("{msg} (line {})", ctx.dbg_line));
                }
                let o = self.gen_expr(obj, ctx, out)?;
                let nm = self.add_str(name);
                let p = self.vreg();
                let _ = writeln!(out, "  {p} = {nm}");
                let r = self.vreg();
                let hint = self.field_hint(name);
                if hint >= 0 {
                    self.need("lumen_struct_get_at", "i64 @lumen_struct_get_at(i64, ptr, i64)");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_struct_get_at(i64 {o}, ptr {p}, i64 {hint})");
                } else {
                    self.need("lumen_struct_get", "i64 @lumen_struct_get(i64, ptr)");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_struct_get(i64 {o}, ptr {p})");
                }
                Ok(r)
            }
            Expr::Deref(_) => match crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)? {
                Some(acc) => self.gen_caccess_load(&acc, ctx, out),
                None => Err("dereference '*' requires a typed pointer (*T)".into()),
            },
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let n = crate::cabi::eval_layout_intrinsic(e, &self.cabi, &HashMap::new())?
                    .ok_or_else(|| "internal: failed to evaluate layout intrinsic".to_string())?;
                if (-(1i64 << 47)..(1i64 << 47)).contains(&n) {
                    let bits = ((n as u64) & 0x0000_FFFF_FFFF_FFFF) | 0x7FF9_0000_0000_0000;
                    Ok(bits.to_string())
                } else {
                    self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {n})");
                    Ok(r)
                }
            }
            Expr::ByteStr(bytes) => {
                let g = self.add_bytes_global(bytes);
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let pi = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {pi} = ptrtoint ptr {g} to i64");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
                Ok(r)
            }
            Expr::Utf16Str(units) => {
                let g = self.add_utf16_global(units);
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let pi = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {pi} = ptrtoint ptr {g} to i64");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
                Ok(r)
            }
            Expr::Zeroed => Ok("9221401712017801216".into()),
            Expr::AddrOf(inner) => {
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                if let Expr::Ident(n) = &**inner {
                    if let Some((sym, _, _)) = self.statics.get(n).cloned() {
                        let pi = self.vreg();
                        let r = self.vreg();
                        let _ = writeln!(out, "  {pi} = ptrtoint ptr @{sym} to i64");
                        let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
                        return Ok(r);
                    }
                    if let Some(f) = self.fns.get(n) {
                        let fsym = if Self::fn_is_nogc(f) {
                            Self::nogc_sym(n)
                        } else {
                            Self::sym(n)
                        };
                        let pi = self.vreg();
                        let r = self.vreg();
                        let _ = writeln!(out, "  {pi} = ptrtoint ptr @{fsym} to i64");
                        let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
                        return Ok(r);
                    }
                    if let Some(ef) = self.externs.get(n).cloned() {
                        self.declare_nogc_extern(&ef)?;
                        let pi = self.vreg();
                        let r = self.vreg();
                        let _ = writeln!(out, "  {pi} = ptrtoint ptr @{} to i64", ef.name);
                        let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
                        return Ok(r);
                    }
                }
                if let Some(acc) = crate::cabi::resolve_addr(inner, &self.cabi, &ctx.var_types)? {
                    let a = self.gen_caccess_addr(&acc, ctx, out)?;
                    let pi = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {pi} = ptrtoint ptr {a} to i64");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
                    return Ok(r);
                }
                Err("address-of '&' in managed functions requires a static, function, or repr(C) field".into())
            }
            Expr::Cast { expr, ty } => {
                let v = self.gen_expr(expr, ctx, out)?;
                match ty {
                    Type::Named(tn) if tn == "f64" => {
                        self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                        let d = self.vreg();
                        let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                        Ok(self.box_float(&d, out))
                    }
                    Type::Named(tn) if tn == "f32" => {
                        self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                        let d = self.vreg();
                        let f = self.vreg();
                        let d2 = self.vreg();
                        let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {v})");
                        let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                        let _ = writeln!(out, "  {d2} = fpext float {f} to double");
                        Ok(self.box_float(&d2, out))
                    }
                    Type::Named(tn) if tn == "bool" => {
                        self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                        let t = self.vreg();
                        let c = self.vreg();
                        let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {v})");
                        let _ = writeln!(out, "  {c} = icmp ne i32 {t}, 0");
                        Ok(self.box_bool(&c, out))
                    }
                    Type::Ptr(_) | Type::FnPtr { .. } => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {v})");
                        Ok(self.box_int(&raw, out))
                    }
                    Type::Named(tn) => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {v})");
                        let out_i = match tn.as_str() {
                            "i8" => {
                                let t = self.vreg();
                                let x = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to i8");
                                let _ = writeln!(out, "  {x} = sext i8 {t} to i64");
                                x
                            }
                            "u8" => {
                                let t = self.vreg();
                                let x = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to i8");
                                let _ = writeln!(out, "  {x} = zext i8 {t} to i64");
                                x
                            }
                            "i16" => {
                                let t = self.vreg();
                                let x = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to i16");
                                let _ = writeln!(out, "  {x} = sext i16 {t} to i64");
                                x
                            }
                            "u16" => {
                                let t = self.vreg();
                                let x = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to i16");
                                let _ = writeln!(out, "  {x} = zext i16 {t} to i64");
                                x
                            }
                            "i32" => {
                                let t = self.vreg();
                                let x = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to i32");
                                let _ = writeln!(out, "  {x} = sext i32 {t} to i64");
                                x
                            }
                            "u32" => {
                                let t = self.vreg();
                                let x = self.vreg();
                                let _ = writeln!(out, "  {t} = trunc i64 {raw} to i32");
                                let _ = writeln!(out, "  {x} = zext i32 {t} to i64");
                                x
                            }
                            _ => raw,
                        };
                        Ok(self.box_int(&out_i, out))
                    }
                    _ => Ok(v),
                }
            }
            Expr::InlineAsm { .. } => {
                Err("inline asm(...) requires `@nogc` or `--kind freestanding`".into())
            }
            Expr::Call { callee, args } => self.gen_call(callee, args, ctx, out),
            Expr::Method { obj, name, args } => self.gen_method(obj, name, args, ctx, out),
            Expr::Closure { fn_name, captures } => self.gen_closure(fn_name, captures, ctx, out),
            Expr::Lambda { .. } => Err("internal: lambda should be lifted before codegen".into()),
            Expr::Await(_) => Err("internal: await should be lowered before codegen".into()),
            Expr::NamedCall { callee, args } => self.gen_ncall(callee, args, ctx, out),
            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => self.gen_listcomp(elem, var, iter, cond, ctx, out),
            Expr::TypeApp { .. } => {
                Err("internal: unmonomorphized type application reached LLVM codegen".into())
            }
        }
    }

    // List comprehension: lower to an accumulator list + a for loop that pushes
    // each (optionally filtered) element. Mirrors codegen.rs:1627 exactly so the
    // result is byte-identical.
    fn gen_listcomp(
        &mut self,
        elem: &Expr,
        var: &str,
        iter: &Expr,
        cond: &Option<Box<Expr>>,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        // arena-allocate the accumulator when this comp initializes a non-escaping
        // local. Clear arena_now before the body so element allocations stay heap.
        let arena = ctx.arena_now;
        ctx.arena_now = false;
        let ctor = if arena {
            "lumen_list_new_arena"
        } else {
            "lumen_list_new"
        };
        self.need(ctor, &format!("i64 @{ctor}(i64)"));
        let acc = format!("__lc_acc_{}", {
            self.tmp += 1;
            self.tmp
        });
        let lst = self.vreg();
        let _ = writeln!(out, "  {lst} = call i64 @{ctor}(i64 0)");
        let accslot = format!("%l.{}", sanitize(&acc));
        let _ = writeln!(out, "  {accslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {lst}, ptr {accslot}");
        ctx.locals.insert(acc.clone(), accslot.clone());

        let push = Stmt::ExprStmt(Expr::Method {
            obj: Box::new(Expr::Ident(acc.clone())),
            name: "push".to_string(),
            args: vec![elem.clone()],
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
            var: var.to_string(),
            iter: iter.clone(),
            body,
        };
        let mut t = false;
        self.gen_stmt(&for_stmt, ctx, out, &mut t)?;
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = load i64, ptr {accslot}");
        Ok(r)
    }

    fn gen_truthy(&mut self, e: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
        // fast path: a proven int/float comparison feeding a branch -> emit the
        // icmp/fcmp i1 directly, skipping the lumen_bool box + lumen_truthy unbox
        // round-trip. Big win for if/while conditions (e.g. fib's `n < 2`).
        if !ctx.has_try && !unbox_off() {
            if let Expr::Binary { op, lhs, rhs } = e {
                if is_cmp(*op) {
                    if self.known_int(lhs, ctx) && self.known_int(rhs, ctx) {
                        let a = self.eval_int(lhs, ctx, out)?;
                        let b = self.eval_int(rhs, ctx, out)?;
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = icmp {} i64 {a}, {b}", icmp_cc(*op));
                        return Ok(r);
                    }
                    if self.known_float(lhs, ctx) && self.known_float(rhs, ctx) {
                        let a = self.eval_float(lhs, ctx, out)?;
                        let b = self.eval_float(rhs, ctx, out)?;
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = fcmp {} double {a}, {b}", fcmp_cc(*op));
                        return Ok(r);
                    }
                }
            }
        }
        let v = self.gen_expr(e, ctx, out)?;
        self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
        let t = self.vreg();
        let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {v})");
        let b = self.vreg();
        let _ = writeln!(out, "  {b} = icmp ne i32 {t}, 0");
        Ok(b)
    }

    fn gen_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        if op == BinOp::Coalesce {
            let slot = self.vreg();
            let _ = writeln!(out, "  {slot} = alloca i64");
            let l = self.gen_expr(lhs, ctx, out)?;
            let is_nil = self.vreg();
            let _ = writeln!(out, "  {is_nil} = icmp eq i64 {l}, 9221964661971222528");
            let keepl = self.label("coal_keep");
            let rhsl = self.label("coal_rhs");
            let end = self.label("coal_end");
            let _ = writeln!(out, "  br i1 {is_nil}, label %{rhsl}, label %{keepl}");
            let _ = writeln!(out, "{keepl}:");
            let _ = writeln!(out, "  store i64 {l}, ptr {slot}");
            let _ = writeln!(out, "  br label %{end}");
            let _ = writeln!(out, "{rhsl}:");
            let r = self.gen_expr(rhs, ctx, out)?;
            let _ = writeln!(out, "  store i64 {r}, ptr {slot}");
            let _ = writeln!(out, "  br label %{end}");
            let _ = writeln!(out, "{end}:");
            let outv = self.vreg();
            let _ = writeln!(out, "  {outv} = load i64, ptr {slot}");
            return Ok(outv);
        }
        // Short-circuit and/or returns a boxed boolean, matching interpreter
        // strict-truthiness semantics rather than returning either operand.
        if op == BinOp::And || op == BinOp::Or {
            let slot = self.vreg();
            let _ = writeln!(out, "  {slot} = alloca i64");
            let l = self.gen_expr(lhs, ctx, out)?;
            self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
            let t = self.vreg();
            let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {l})");
            let c = self.vreg();
            let _ = writeln!(out, "  {c} = icmp ne i32 {t}, 0");
            let rhsl = self.label("sc_rhs");
            let shortl = self.label("sc_short");
            let end = self.label("sc_end");
            if op == BinOp::And {
                // if l truthy -> eval rhs; else return false
                let _ = writeln!(out, "  br i1 {c}, label %{rhsl}, label %{shortl}");
            } else {
                // or: if l truthy -> return true; else eval rhs
                let _ = writeln!(out, "  br i1 {c}, label %{shortl}, label %{rhsl}");
            }
            let _ = writeln!(out, "{rhsl}:");
            let rv = self.gen_expr(rhs, ctx, out)?;
            let rt = self.vreg();
            let _ = writeln!(out, "  {rt} = call i32 @lumen_truthy(i64 {rv})");
            let rc = self.vreg();
            let _ = writeln!(out, "  {rc} = icmp ne i32 {rt}, 0");
            let rb = self.box_bool(&rc, out);
            let _ = writeln!(out, "  store i64 {rb}, ptr {slot}");
            let _ = writeln!(out, "  br label %{end}");
            let _ = writeln!(out, "{shortl}:");
            let short: u64 = if op == BinOp::And {
                9221683186994511872
            } else {
                9221683186994511873
            };
            let _ = writeln!(out, "  store i64 {short}, ptr {slot}");
            let _ = writeln!(out, "  br label %{end}");
            let _ = writeln!(out, "{end}:");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
            return Ok(r);
        }

        // unboxed int fast path: both sides proven int -> inline i64 math, no
        // runtime call. Box the result (compares -> bool). Mirrors the asm
        // backend; wrap48 keeps overflow identical. Skipped in try-functions:
        // the custom setjmp/longjmp can clobber raw SSA temps that live across
        // it, so there we stay fully boxed (runtime calls are opaque, safe).
        if !ctx.has_try && !unbox_off() && self.known_int(lhs, ctx) && self.known_int(rhs, ctx) {
            if let Some(res) = self.int_binop(op, lhs, rhs, ctx, out)? {
                return Ok(res);
            }
        }
        // unboxed float fast path: both sides proven float -> inline f64 math
        // (no fast-math flags, so IEEE-identical to the runtime). Box = bitcast.
        if !ctx.has_try && !unbox_off() && self.known_float(lhs, ctx) && self.known_float(rhs, ctx)
        {
            if let Some(res) = self.float_binop(op, lhs, rhs, ctx, out)? {
                return Ok(res);
            }
        }

        let l = self.gen_expr(lhs, ctx, out)?;
        let r = self.gen_expr(rhs, ctx, out)?;
        let f = runtime_op(op);
        self.need_call(f, 2);
        let res = self.vreg();
        let _ = writeln!(out, "  {res} = call i64 @{f}(i64 {l}, i64 {r})");
        Ok(res)
    }

    // Is e provably a plain i64 (so we can compute it unboxed)? Conservative:
    // int literals, proven-int idents/params, int-returning calls, and int ops
    // over int operands. Anything else -> false (stay boxed).
    fn known_int(&self, e: &Expr, ctx: &Ctx) -> bool {
        match e {
            Expr::Int(_) | Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => true,
            Expr::Ident(n) => self.info.is_ivar(&ctx.func, n),
            Expr::Unary {
                op: UnOp::Neg | UnOp::BitNot,
                expr,
            } => self.known_int(expr, ctx),
            Expr::Binary { op, lhs, rhs } => {
                // Div/Mod only when the divisor is a nonzero int literal: then
                // the runtime's zero-check is moot and C-truncating srem/sdiv
                // matches lumen_div/lumen_mod exactly. Otherwise stay boxed.
                let arith = matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::BitAnd
                        | BinOp::BitOr
                        | BinOp::BitXor
                );
                let divmod = matches!(op, BinOp::Div | BinOp::Mod) && nonzero_lit(rhs);
                let shift = matches!(op, BinOp::Shl | BinOp::Shr)
                    && matches!(&**rhs, Expr::Int(k) if *k >= 0);
                (arith || divmod || shift)
                    && self.known_int(lhs, ctx)
                    && self.known_int(rhs, ctx)
            }
            Expr::Call { callee, .. } => {
                matches!(&**callee, Expr::Ident(n) if self.info.int_ret.contains(n))
            }
            Expr::Field { .. } | Expr::Deref(_)
                if self
                    .resolve_caccess_ty(e, ctx)
                    .is_some_and(|t| Self::ctype_is_int_scalar(&t)) =>
            {
                true
            }
            // Reading a proven C access or int-list at an index yields an int.
            Expr::Index { obj, index } => {
                if self
                    .resolve_caccess_ty(e, ctx)
                    .is_some_and(|t| Self::ctype_is_int_scalar(&t))
                {
                    return true;
                }
                matches!(&**obj, Expr::Ident(n) if self.info.is_ilist(&ctx.func, n))
                    && self.known_int(index, ctx)
            }
            // `.len()` on a proven list is the list length field: an int with no
            // runtime call or boxing. Removes lumen_len/lumen_from_int from loop
            // conditions like `while i < xs.len()` (O3).
            Expr::Method { obj, name, args } if name == "len" && args.is_empty() => {
                matches!(&**obj, Expr::Ident(n)
                    if self.info.is_ilist(&ctx.func, n) || self.info.is_flist(&ctx.func, n))
            }
            _ => false,
        }
    }

    // Evaluate a proven-int expr to a RAW i64 (unboxed). Leaves unbox via
    // shift; arithmetic stays raw with wrap48 after add/sub/mul.
    fn eval_int(&mut self, e: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
        match e {
            Expr::Int(n) => Ok(format!("{n}")),
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let n = crate::cabi::eval_layout_intrinsic(e, &self.cabi, &HashMap::new())?
                    .ok_or_else(|| "internal: failed to evaluate layout intrinsic".to_string())?;
                Ok(format!("{n}"))
            }
            // raw-int slot: the alloca already holds a plain i64, load it directly
            Expr::Ident(n) if ctx.raw_slots.contains(n) && ctx.locals.contains_key(n) => {
                let slot = ctx.locals.get(n).unwrap().clone();
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
                Ok(r)
            }
            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } => {
                let a = self.eval_int(expr, ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = sub i64 0, {a}");
                Ok(r)
            }
            Expr::Unary {
                op: UnOp::BitNot,
                expr,
            } if self.known_int(expr, ctx) => {
                let a = self.eval_int(expr, ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = xor i64 {a}, -1");
                Ok(r)
            }
            Expr::Binary { op, lhs, rhs }
                if matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::BitAnd
                        | BinOp::BitOr
                        | BinOp::BitXor
                ) && self.known_int(lhs, ctx)
                    && self.known_int(rhs, ctx) =>
            {
                let a = self.eval_int(lhs, ctx, out)?;
                let b = self.eval_int(rhs, ctx, out)?;
                let r = self.vreg();
                let inst = match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    BinOp::Mul => "mul",
                    BinOp::BitAnd => "and",
                    BinOp::BitOr => "or",
                    BinOp::BitXor => "xor",
                    _ => unreachable!(),
                };
                let _ = writeln!(out, "  {r} = {inst} i64 {a}, {b}");
                Ok(r)
            }
            Expr::Binary { op, lhs, rhs }
                if matches!(op, BinOp::Shl | BinOp::Shr)
                    && matches!(&**rhs, Expr::Int(k) if *k >= 0)
                    && self.known_int(lhs, ctx) =>
            {
                let a = self.eval_int(lhs, ctx, out)?;
                let Expr::Int(k) = &**rhs else {
                    unreachable!()
                };
                let sh = *k;
                if sh >= 64 {
                    if *op == BinOp::Shl {
                        Ok("0".to_string())
                    } else {
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = ashr i64 {a}, 63");
                        Ok(r)
                    }
                } else {
                    let r = self.vreg();
                    let inst = if *op == BinOp::Shl { "shl" } else { "ashr" };
                    let _ = writeln!(out, "  {r} = {inst} i64 {a}, {sh}");
                    Ok(r)
                }
            }
            // div/mod by a nonzero int literal: C-truncating sdiv/srem matches
            // the runtime exactly; result stays in range so no wrap48 needed.
            Expr::Binary { op, lhs, rhs }
                if matches!(op, BinOp::Div | BinOp::Mod)
                    && nonzero_lit(rhs)
                    && self.known_int(lhs, ctx) =>
            {
                let a = self.eval_int(lhs, ctx, out)?;
                let b = self.eval_int(rhs, ctx, out)?;
                let r = self.vreg();
                let inst = if *op == BinOp::Div { "sdiv" } else { "srem" };
                let _ = writeln!(out, "  {r} = {inst} i64 {a}, {b}");
                Ok(r)
            }
            Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_)
                if self
                    .resolve_caccess_ty(e, ctx)
                    .is_some_and(|t| Self::ctype_is_int_scalar(&t)) =>
            {
                use crate::cabi::CType;
                let acc = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)?
                    .ok_or_else(|| "internal: caccess resolution vanished".to_string())?;
                let a = self.gen_caccess_addr(&acc, ctx, out)?;
                let vol = if acc.is_volatile { " volatile" } else { "" };
                let align = if acc.is_volatile {
                    String::new()
                } else {
                    format!(", align {}", acc.align.max(1))
                };
                match &acc.ty {
                    CType::I8 => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = sext i8 {v} to i64");
                        Ok(x)
                    }
                    CType::I16 => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i16, ptr {a}{align}");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = sext i16 {v} to i64");
                        Ok(x)
                    }
                    CType::I32 => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i32, ptr {a}{align}");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = sext i32 {v} to i64");
                        Ok(x)
                    }
                    CType::U8 => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = zext i8 {v} to i64");
                        Ok(x)
                    }
                    CType::U16 => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i16, ptr {a}{align}");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = zext i16 {v} to i64");
                        Ok(x)
                    }
                    CType::U32 => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i32, ptr {a}{align}");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = zext i32 {v} to i64");
                        Ok(x)
                    }
                    CType::I64 | CType::U64 | CType::Ptr(_) => {
                        let v = self.vreg();
                        let _ = writeln!(out, "  {v} = load{vol} i64, ptr {a}{align}");
                        Ok(v)
                    }
                    _ => unreachable!(),
                }
            }
            // O3: proven int-list read. The fast path loads the boxed element
            // inline with a bounds check; negative/out-of-range falls back to
            // lumen_index_get so the error text and location match every other
            // engine. Mirrors the asm backend's ilidx fast path.
            Expr::Index { obj, index }
                if matches!(&**obj, Expr::Ident(n) if self.info.is_ilist(&ctx.func, n))
                    && self.known_int(index, ctx)
                    && std::env::var("LUMEN_NO_LISTFAST").is_err() =>
            {
                let o = self.gen_expr(obj, ctx, out)?;
                let i = self.eval_int(index, ctx, out)?;
                let p = self.vreg();
                let _ = writeln!(out, "  {p} = and i64 {o}, 281474976710655");
                let lp0 = self.vreg();
                let _ = writeln!(out, "  {lp0} = inttoptr i64 {p} to ptr");
                let lp = self.vreg();
                let _ = writeln!(out, "  {lp} = getelementptr i8, ptr {lp0}, i64 16");
                let len = self.vreg();
                let _ = writeln!(out, "  {len} = load i64, ptr {lp}");
                // unsigned compare also rejects negative indices (they wrap)
                let oob = self.vreg();
                let _ = writeln!(out, "  {oob} = icmp uge i64 {i}, {len}");
                let slow = self.label("ilidx_slow");
                let fast = self.label("ilidx_fast");
                let end = self.label("ilidx_end");
                let _ = writeln!(out, "  br i1 {oob}, label %{slow}, label %{fast}");
                let _ = writeln!(out, "{fast}:");
                let ip = self.vreg();
                let _ = writeln!(out, "  {ip} = getelementptr i8, ptr {lp0}, i64 32");
                let items = self.vreg();
                let _ = writeln!(out, "  {items} = load ptr, ptr {ip}");
                let ep = self.vreg();
                let _ = writeln!(out, "  {ep} = getelementptr i64, ptr {items}, i64 {i}");
                let ev = self.vreg();
                let _ = writeln!(out, "  {ev} = load i64, ptr {ep}");
                let _ = writeln!(out, "  br label %{end}");
                let _ = writeln!(out, "{slow}:");
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                self.need("lumen_index_get", "i64 @lumen_index_get(i64, i64)");
                let ib = self.vreg();
                let _ = writeln!(out, "  {ib} = call i64 @lumen_from_int(i64 {i})");
                let bv = self.vreg();
                let _ = writeln!(out, "  {bv} = call i64 @lumen_index_get(i64 {o}, i64 {ib})");
                let _ = writeln!(out, "  br label %{end}");
                let _ = writeln!(out, "{end}:");
                let boxed = self.vreg();
                let _ = writeln!(out, "  {boxed} = phi i64 [ {ev}, %{fast} ], [ {bv}, %{slow} ]");
                Ok(self.unbox_int(&boxed, out))
            }
            // O3: `.len()` on a proven list reads the length field directly.
            // Guarded by the same ilist/flist proofs as the index fast paths, so
            // the receiver is known to be a LumenList (layout: len at +16).
            Expr::Method { obj, name, args }
                if name == "len"
                    && args.is_empty()
                    && matches!(&**obj, Expr::Ident(n)
                        if self.info.is_ilist(&ctx.func, n) || self.info.is_flist(&ctx.func, n))
                    && std::env::var("LUMEN_NO_LISTFAST").is_err() =>
            {
                let o = self.gen_expr(obj, ctx, out)?;
                let p = self.vreg();
                let _ = writeln!(out, "  {p} = and i64 {o}, 281474976710655");
                let pp = self.vreg();
                let _ = writeln!(out, "  {pp} = inttoptr i64 {p} to ptr");
                let lp = self.vreg();
                let _ = writeln!(out, "  {lp} = getelementptr i8, ptr {pp}, i64 16");
                let len = self.vreg();
                let _ = writeln!(out, "  {len} = load i64, ptr {lp}");
                Ok(len)
            }
            // Raw variant call: the result is already a raw i64, so calling it
            // directly avoids a box-then-unbox round trip. Requires every arg
            // to be provably int (the variant's ABI); otherwise take the boxed
            // call below and unbox normally.
            Expr::Call { callee, args }
                if matches!(&**callee, Expr::Ident(n) if self.raw_syms.contains(n)) =>
            {
                let Expr::Ident(n) = &**callee else {
                    unreachable!()
                };
                if args.iter().all(|a| self.known_int(a, ctx))
                    && self
                        .fns
                        .get(n)
                        .is_some_and(|f| f.params.len() == args.len())
                {
                    return self.gen_raw_call(n, args, ctx, out);
                }
                let v = self.gen_expr(e, ctx, out)?;
                Ok(self.unbox_int(&v, out))
            }
            // any other proven-int expr (ident, call): eval boxed then unbox
            _ => {
                let v = self.gen_expr(e, ctx, out)?;
                Ok(self.unbox_int(&v, out))
            }
        }
    }

    // Unbox a boxed integer (inline 48-bit TAG_INT fast path, OBJ_INT64 slow path).
    fn unbox_int(&mut self, v: &str, out: &mut String) -> String {
        self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
        let tag = self.vreg();
        let is48 = self.vreg();
        let fast = self.label("ui_fast");
        let slow = self.label("ui_slow");
        let end = self.label("ui_end");
        let _ = writeln!(out, "  {tag} = lshr i64 {v}, 48");
        let _ = writeln!(out, "  {is48} = icmp eq i64 {tag}, 32761");
        let _ = writeln!(out, "  br i1 {is48}, label %{fast}, label %{slow}");
        let _ = writeln!(out, "{fast}:");
        let s = self.vreg();
        let rf = self.vreg();
        let _ = writeln!(out, "  {s} = shl i64 {v}, 16");
        let _ = writeln!(out, "  {rf} = ashr i64 {s}, 16");
        let _ = writeln!(out, "  br label %{end}");
        let _ = writeln!(out, "{slow}:");
        let rs = self.vreg();
        let _ = writeln!(out, "  {rs} = call i64 @lumen_to_int(i64 {v})");
        let _ = writeln!(out, "  br label %{end}");
        let _ = writeln!(out, "{end}:");
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = phi i64 [ {rf}, %{fast} ], [ {rs}, %{slow} ]");
        r
    }

    /// Like `unbox_int`, but the slow path calls `lumen_caddr`, so a cbuf
    /// (a repr(C) struct held by value) yields its storage address.
    fn unbox_addr(&mut self, v: &str, out: &mut String) -> String {
        self.need("lumen_caddr", "i64 @lumen_caddr(i64)");
        let tag = self.vreg();
        let is48 = self.vreg();
        let fast = self.label("ua_fast");
        let slow = self.label("ua_slow");
        let end = self.label("ua_end");
        let _ = writeln!(out, "  {tag} = lshr i64 {v}, 48");
        let _ = writeln!(out, "  {is48} = icmp eq i64 {tag}, 32761");
        let _ = writeln!(out, "  br i1 {is48}, label %{fast}, label %{slow}");
        let _ = writeln!(out, "{fast}:");
        let s = self.vreg();
        let rf = self.vreg();
        let _ = writeln!(out, "  {s} = shl i64 {v}, 16");
        let _ = writeln!(out, "  {rf} = ashr i64 {s}, 16");
        let _ = writeln!(out, "  br label %{end}");
        let _ = writeln!(out, "{slow}:");
        let rs = self.vreg();
        let _ = writeln!(out, "  {rs} = call i64 @lumen_caddr(i64 {v})");
        let _ = writeln!(out, "  br label %{end}");
        let _ = writeln!(out, "{end}:");
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = phi i64 [ {rf}, %{fast} ], [ {rs}, %{slow} ]");
        r
    }

    // Box a raw i64 (inline 48-bit TAG_INT fast path, OBJ_INT64 slow path).
    fn box_int(&mut self, raw: &str, out: &mut String) -> String {
        self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
        let sh = self.vreg();
        let se = self.vreg();
        let fits = self.vreg();
        let fast = self.label("bi_fast");
        let slow = self.label("bi_slow");
        let end = self.label("bi_end");
        let _ = writeln!(out, "  {sh} = shl i64 {raw}, 16");
        let _ = writeln!(out, "  {se} = ashr i64 {sh}, 16");
        let _ = writeln!(out, "  {fits} = icmp eq i64 {se}, {raw}");
        let _ = writeln!(out, "  br i1 {fits}, label %{fast}, label %{slow}");
        let _ = writeln!(out, "{fast}:");
        let m = self.vreg();
        let bf = self.vreg();
        let _ = writeln!(out, "  {m} = and i64 {raw}, 281474976710655"); // (1<<48)-1
        let _ = writeln!(out, "  {bf} = or i64 {m}, 9221401712017801216"); // 0x7FF9000000000000
        let _ = writeln!(out, "  br label %{end}");
        let _ = writeln!(out, "{slow}:");
        let bs = self.vreg();
        let _ = writeln!(out, "  {bs} = call i64 @lumen_from_int(i64 {raw})");
        let _ = writeln!(out, "  br label %{end}");
        let _ = writeln!(out, "{end}:");
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = phi i64 [ {bf}, %{fast} ], [ {bs}, %{slow} ]");
        r
    }

    // both operands proven int: compute unboxed, box the result. Returns None
    // for ops we don't fast-path (Pow, In, NotIn) so the caller falls back.
    fn int_binop(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<Option<String>, String> {
        // arithmetic -> raw result, box it. Div/Mod included only when known_int
        // already proved the divisor is a nonzero literal (eval_int emits sdiv/srem).
        let divmod_ok = matches!(op, BinOp::Div | BinOp::Mod) && nonzero_lit(rhs);
        let shift_ok = matches!(op, BinOp::Shl | BinOp::Shr)
            && matches!(rhs, Expr::Int(k) if *k >= 0);
        if matches!(
            op,
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor
        ) || divmod_ok
            || shift_ok
        {
            let raw = self.eval_int(
                &Expr::Binary {
                    op,
                    lhs: Box::new(lhs.clone()),
                    rhs: Box::new(rhs.clone()),
                },
                ctx,
                out,
            )?;
            return Ok(Some(self.box_int(&raw, out)));
        }
        // compares -> icmp on raw, box as bool
        let cc = match op {
            BinOp::Eq => "eq",
            BinOp::Ne => "ne",
            BinOp::Lt => "slt",
            BinOp::Le => "sle",
            BinOp::Gt => "sgt",
            BinOp::Ge => "sge",
            _ => return Ok(None), // Pow / In / NotIn: not fast-pathed
        };
        let a = self.eval_int(lhs, ctx, out)?;
        let b = self.eval_int(rhs, ctx, out)?;
        let c = self.vreg();
        let _ = writeln!(out, "  {c} = icmp {cc} i64 {a}, {b}");
        Ok(Some(self.box_bool(&c, out)))
    }

    // Is e provably an f64? Float literals, proven-float idents/params,
    // float-returning calls, float ops over float operands.
    fn known_float(&self, e: &Expr, ctx: &Ctx) -> bool {
        match e {
            Expr::Float(_) => true,
            Expr::Ident(n) => self.info.is_fvar(&ctx.func, n),
            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } => self.known_float(expr, ctx),
            Expr::Binary { op, lhs, rhs } => {
                matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div)
                    && self.known_float(lhs, ctx)
                    && self.known_float(rhs, ctx)
            }
            Expr::Call { callee, args } => match &**callee {
                // gen_call reaches the builtin conversion whenever no local
                // shadows it; it returns a float or raises.
                Expr::Ident(n) if n == "float" => args.len() == 1 && !ctx.locals.contains_key(n),
                Expr::Ident(n) => self.info.float_ret.contains(n),
                _ => false,
            },
            // The builtin math functions in types::FLOAT_MATH return a float or
            // raise; the guard is gen_method's test for a module call.
            Expr::Method { obj, name, args } => {
                matches!(&**obj, Expr::Ident(m) if m == "math" && self.math_is_module(ctx))
                    && crate::types::is_float_math(name, args.len())
            }
            Expr::Field { .. } | Expr::Deref(_)
                if self
                    .resolve_caccess_ty(e, ctx)
                    .is_some_and(|t| matches!(t, crate::cabi::CType::F32 | crate::cabi::CType::F64)) =>
            {
                true
            }
            // A field every write of which stores a float (types::float_fields):
            // the read yields a float or raises. eval_float reads it boxed and
            // reinterprets the bits.
            Expr::Field { obj, name } if self.resolve_caccess_ty(e, ctx).is_none() => {
                self.info.is_float_field_read(obj, name)
            }
            // Reading a proven C float access or float-list at an index yields a float.
            Expr::Index { obj, index } => {
                if self
                    .resolve_caccess_ty(e, ctx)
                    .is_some_and(|t| matches!(t, crate::cabi::CType::F32 | crate::cabi::CType::F64))
                {
                    return true;
                }
                matches!(&**obj, Expr::Ident(n) if self.info.is_flist(&ctx.func, n))
                    && self.known_int(index, ctx)
            }
            _ => false,
        }
    }

    /// `math` resolves to the builtin module in this function (the same test
    /// gen_method applies before it emits a module call).
    fn math_is_module(&self, ctx: &Ctx) -> bool {
        crate::builtins::is_module("math")
            && !ctx.locals.contains_key("math")
            && !ctx.raw_slots.contains("math")
            && !self.statics.contains_key("math")
    }

    // A boxed float, including canonical NaN, has a valid f64 bit pattern.
    fn eval_float(&mut self, e: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
        match e {
            Expr::Float(f) => Ok(fmt_double(*f)),
            Expr::Ident(n) if ctx.raw_fslots.contains(n) && ctx.locals.contains_key(n) => {
                let slot = ctx.locals[n].clone();
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load double, ptr {slot}");
                Ok(r)
            }
            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } => {
                let a = self.eval_float(expr, ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = fneg double {a}");
                Ok(r)
            }
            Expr::Binary { op, lhs, rhs }
                if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div)
                    && self.known_float(lhs, ctx)
                    && self.known_float(rhs, ctx) =>
            {
                let a = self.eval_float(lhs, ctx, out)?;
                let b = self.eval_float(rhs, ctx, out)?;
                let inst = match op {
                    BinOp::Add => "fadd",
                    BinOp::Sub => "fsub",
                    BinOp::Mul => "fmul",
                    BinOp::Div => "fdiv",
                    _ => unreachable!(),
                };
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = {inst} double {a}, {b}");
                Ok(r)
            }
            Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_)
                if self
                    .resolve_caccess_ty(e, ctx)
                    .is_some_and(|t| matches!(t, crate::cabi::CType::F32 | crate::cabi::CType::F64)) =>
            {
                use crate::cabi::CType;
                let acc = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)?
                    .ok_or_else(|| "internal: caccess resolution vanished".to_string())?;
                let a = self.gen_caccess_addr(&acc, ctx, out)?;
                let vol = if acc.is_volatile { " volatile" } else { "" };
                let align = if acc.is_volatile {
                    String::new()
                } else {
                    format!(", align {}", acc.align.max(1))
                };
                if matches!(acc.ty, CType::F32) {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} float, ptr {a}{align}");
                    let d = self.vreg();
                    let _ = writeln!(out, "  {d} = fpext float {v} to double");
                    Ok(d)
                } else {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} double, ptr {a}{align}");
                    Ok(v)
                }
            }
            // O3: proven float-list read (mirror of the int-list fast path; a
            // Lumen float IS its own f64 bits, so the loaded word bitcasts).
            Expr::Index { obj, index }
                if matches!(&**obj, Expr::Ident(n) if self.info.is_flist(&ctx.func, n))
                    && self.known_int(index, ctx)
                    && std::env::var("LUMEN_NO_LISTFAST").is_err() =>
            {
                let o = self.gen_expr(obj, ctx, out)?;
                let i = self.eval_int(index, ctx, out)?;
                let p = self.vreg();
                let _ = writeln!(out, "  {p} = and i64 {o}, 281474976710655");
                let lp0 = self.vreg();
                let _ = writeln!(out, "  {lp0} = inttoptr i64 {p} to ptr");
                let lp = self.vreg();
                let _ = writeln!(out, "  {lp} = getelementptr i8, ptr {lp0}, i64 16");
                let len = self.vreg();
                let _ = writeln!(out, "  {len} = load i64, ptr {lp}");
                let oob = self.vreg();
                let _ = writeln!(out, "  {oob} = icmp uge i64 {i}, {len}");
                let slow = self.label("flidx_slow");
                let fast = self.label("flidx_fast");
                let end = self.label("flidx_end");
                let _ = writeln!(out, "  br i1 {oob}, label %{slow}, label %{fast}");
                let _ = writeln!(out, "{fast}:");
                let ip = self.vreg();
                let _ = writeln!(out, "  {ip} = getelementptr i8, ptr {lp0}, i64 32");
                let items = self.vreg();
                let _ = writeln!(out, "  {items} = load ptr, ptr {ip}");
                let ep = self.vreg();
                let _ = writeln!(out, "  {ep} = getelementptr i64, ptr {items}, i64 {i}");
                let ev = self.vreg();
                let _ = writeln!(out, "  {ev} = load i64, ptr {ep}");
                let fv = self.vreg();
                let _ = writeln!(out, "  {fv} = bitcast i64 {ev} to double");
                let _ = writeln!(out, "  br label %{end}");
                let _ = writeln!(out, "{slow}:");
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                self.need("lumen_index_get", "i64 @lumen_index_get(i64, i64)");
                let ib = self.vreg();
                let _ = writeln!(out, "  {ib} = call i64 @lumen_from_int(i64 {i})");
                let bv = self.vreg();
                let _ = writeln!(out, "  {bv} = call i64 @lumen_index_get(i64 {o}, i64 {ib})");
                let sv = self.vreg();
                let _ = writeln!(out, "  {sv} = bitcast i64 {bv} to double");
                let _ = writeln!(out, "  br label %{end}");
                let _ = writeln!(out, "{end}:");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = phi double [ {fv}, %{fast} ], [ {sv}, %{slow} ]");
                Ok(r)
            }
            // Exact math on proven floats: one LLVM operation with the same IEEE
            // result as the runtime's libm call. min/max keep the runtime's
            // `x < y ? x : y` NaN behaviour.
            Expr::Method { obj, name, args }
                if matches!(&**obj, Expr::Ident(m) if m == "math")
                    && self.known_float(e, ctx)
                    && args.iter().all(|a| self.known_float(a, ctx))
                    && (float_intrinsic(name, args.len()).is_some()
                        || matches!(name.as_str(), "min" | "max")) =>
            {
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval_float(a, ctx, out)?);
                }
                let r = self.vreg();
                if let Some(f) = float_intrinsic(name, args.len()) {
                    let params = vec!["double"; args.len()].join(", ");
                    self.need(f, &format!("double @{f}({params})"));
                    let a = vals
                        .iter()
                        .map(|v| format!("double {v}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let _ = writeln!(out, "  {r} = call double @{f}({a})");
                } else {
                    let c = self.vreg();
                    let cmp = if name == "min" { "olt" } else { "ogt" };
                    let _ = writeln!(out, "  {c} = fcmp {cmp} double {}, {}", vals[0], vals[1]);
                    let _ = writeln!(out, "  {r} = select i1 {c}, double {}, double {}", vals[0], vals[1]);
                }
                Ok(r)
            }
            // ident / call: eval boxed then bitcast i64 -> double
            _ => {
                let v = self.gen_expr(e, ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = bitcast i64 {v} to double");
                Ok(r)
            }
        }
    }

    // Raw arithmetic can produce signed NaNs whose bits also encode pointers.
    fn box_float(&mut self, raw: &str, out: &mut String) -> String {
        let bits = self.vreg();
        let nan = self.vreg();
        let r = self.vreg();
        let _ = writeln!(out, "  {bits} = bitcast double {raw} to i64");
        let _ = writeln!(out, "  {nan} = fcmp uno double {raw}, 0.0");
        let _ = writeln!(
            out,
            "  {r} = select i1 {nan}, i64 {LUMEN_CANON_NAN_BITS}, i64 {bits}"
        );
        r
    }

    // both operands proven float: compute unboxed, box the result. Compares
    // return a boxed bool. Returns None for Pow/Mod/In (not fast-pathed).
    fn float_binop(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<Option<String>, String> {
        if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) {
            let raw = self.eval_float(
                &Expr::Binary {
                    op,
                    lhs: Box::new(lhs.clone()),
                    rhs: Box::new(rhs.clone()),
                },
                ctx,
                out,
            )?;
            return Ok(Some(self.box_float(&raw, out)));
        }
        let cc = match op {
            BinOp::Eq => "oeq",
            BinOp::Ne => "one",
            BinOp::Lt => "olt",
            BinOp::Le => "ole",
            BinOp::Gt => "ogt",
            BinOp::Ge => "oge",
            _ => return Ok(None), // Pow / Mod / In: not fast-pathed
        };
        let a = self.eval_float(lhs, ctx, out)?;
        let b = self.eval_float(rhs, ctx, out)?;
        let c = self.vreg();
        let _ = writeln!(out, "  {c} = fcmp {cc} double {a}, {b}");
        Ok(Some(self.box_bool(&c, out)))
    }

    fn gen_fstring(
        &mut self,
        parts: &[FStrPart],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        self.need("lumen_str_new", "i64 @lumen_str_new(ptr)");
        self.need("lumen_str_concat_n", "i64 @lumen_str_concat_n(ptr, i64)");
        self.need("lumen_to_str", "i64 @lumen_to_str(i64)");
        if parts.is_empty() {
            let empty = self.add_str("");
            let ep = self.vreg();
            let _ = writeln!(out, "  {ep} = {empty}");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_str_new_len(ptr {ep}, i64 0)");
            return Ok(r);
        }
        // Each piece lives in a stack slot until the runtime call, so the
        // conservative GC can see it while later pieces allocate. One runtime
        // call allocates exactly one result string (LB-15); the old chain of
        // binary concats copied the whole prefix on every part (O(n^2)).
        let arr = self.vreg();
        let _ = writeln!(out, "  {arr} = alloca i64, i64 {}", parts.len());
        for (i, p) in parts.iter().enumerate() {
            let piece = match p {
                FStrPart::Lit(l) => self.emit_str_lit(l, out),
                FStrPart::Expr(e) => {
                    let v = self.gen_expr(e, ctx, out)?;
                    let s = self.vreg();
                    let _ = writeln!(out, "  {s} = call i64 @lumen_to_str(i64 {v})");
                    s
                }
            };
            let slot = self.vreg();
            let _ = writeln!(
                out,
                "  {slot} = getelementptr i64, ptr {arr}, i64 {i}"
            );
            let _ = writeln!(out, "  store i64 {piece}, ptr {slot}");
        }
        let r = self.vreg();
        let _ = writeln!(
            out,
            "  {r} = call i64 @lumen_str_concat_n(ptr {arr}, i64 {})",
            parts.len()
        );
        Ok(r)
    }

    fn gen_rangelist(
        &mut self,
        lo: &Expr,
        hi: &Expr,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
        self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
        self.need("lumen_range_check", "void @lumen_range_check(i64, i64)");
        self.need("lumen_list_new", "i64 @lumen_list_new(i64)");
        self.need("lumen_list_push", "void @lumen_list_push(i64, i64)");
        let lov = self.gen_expr(lo, ctx, out)?;
        let hiv = self.gen_expr(hi, ctx, out)?;
        let lo_i = self.vreg();
        let _ = writeln!(out, "  {lo_i} = call i64 @lumen_to_int(i64 {lov})");
        let hi_i = self.vreg();
        let _ = writeln!(out, "  {hi_i} = call i64 @lumen_to_int(i64 {hiv})");
        let _ = writeln!(
            out,
            "  call void @lumen_range_check(i64 {lo_i}, i64 {hi_i})"
        );
        let lst = self.vreg();
        let _ = writeln!(out, "  {lst} = call i64 @lumen_list_new(i64 0)");
        let lslot = self.vreg();
        let _ = writeln!(out, "  {lslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {lst}, ptr {lslot}");
        let islot = self.vreg();
        let _ = writeln!(out, "  {islot} = alloca i64");
        let _ = writeln!(out, "  store i64 {lo_i}, ptr {islot}");
        let limslot = self.vreg();
        let _ = writeln!(out, "  {limslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {hi_i}, ptr {limslot}");
        let top = self.label("rtop");
        let bodyl = self.label("rbody");
        let end = self.label("rend");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{top}:");
        let i = self.vreg();
        let _ = writeln!(out, "  {i} = load i64, ptr {islot}");
        let lim = self.vreg();
        let _ = writeln!(out, "  {lim} = load i64, ptr {limslot}");
        let cmp = self.vreg();
        let _ = writeln!(out, "  {cmp} = icmp slt i64 {i}, {lim}");
        let _ = writeln!(out, "  br i1 {cmp}, label %{bodyl}, label %{end}");
        let _ = writeln!(out, "{bodyl}:");
        let bx = self.vreg();
        let _ = writeln!(out, "  {bx} = call i64 @lumen_from_int(i64 {i})");
        let ll = self.vreg();
        let _ = writeln!(out, "  {ll} = load i64, ptr {lslot}");
        let _ = writeln!(out, "  call void @lumen_list_push(i64 {ll}, i64 {bx})");
        let i2 = self.vreg();
        let _ = writeln!(out, "  {i2} = add i64 {i}, 1");
        let _ = writeln!(out, "  store i64 {i2}, ptr {islot}");
        let _ = writeln!(out, "  br label %{top}");
        let _ = writeln!(out, "{end}:");
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = load i64, ptr {lslot}");
        Ok(r)
    }

    fn gen_call(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let name = match callee {
            Expr::Ident(n) => n.clone(),
            other => return self.gen_indirect(other, args, ctx, out),
        };
        // local var holding a callable -> indirect (shadows global functions/structs)
        if ctx.locals.contains_key(&name) {
            return self.gen_indirect(callee, args, ctx, out);
        }

        // builtins
        match name.as_str() {
            "print" => {
                if args.is_empty() {
                    self.need("lumen_print_nl", "void @lumen_print_nl()");
                    self.need("lumen_nil", "i64 @lumen_nil()");
                    let _ = writeln!(out, "  call void @lumen_print_nl()");
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                    return Ok(r);
                }
                if args.len() == 1 {
                    self.need("lumen_print", "void @lumen_print(i64)");
                    self.need("lumen_nil", "i64 @lumen_nil()");
                    let v = self.gen_expr(&args[0], ctx, out)?;
                    let _ = writeln!(out, "  call void @lumen_print(i64 {v})");
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                    return Ok(r);
                }
                self.need("lumen_print_part", "void @lumen_print_part(i64)");
                self.need("lumen_print_space", "void @lumen_print_space()");
                self.need("lumen_print_nl", "void @lumen_print_nl()");
                self.need("lumen_nil", "i64 @lumen_nil()");
                // Evaluate every argument before writing any: an argument
                // that raises must not leave the earlier ones printed.
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.gen_expr(a, ctx, out)?);
                }
                for (i, v) in vals.iter().enumerate() {
                    if i > 0 {
                        let _ = writeln!(out, "  call void @lumen_print_space()");
                    }
                    let _ = writeln!(out, "  call void @lumen_print_part(i64 {v})");
                }
                let _ = writeln!(out, "  call void @lumen_print_nl()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            "len" => {
                self.check_arity(&name, args.len(), 1)?;
                self.need("lumen_len", "i64 @lumen_len(i64)");
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let v = self.gen_expr(&args[0], ctx, out)?;
                let n = self.vreg();
                let _ = writeln!(out, "  {n} = call i64 @lumen_len(i64 {v})");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {n})");
                return Ok(r);
            }
            "str" | "int" | "float" => {
                self.check_arity(&name, args.len(), 1)?;
                let sym = match name.as_str() {
                    "str" => "lumen_to_str",
                    "int" => "lumen_to_int_val",
                    _ => "lumen_to_float_val",
                };
                self.need_call(sym, 1);
                let v = self.gen_expr(&args[0], ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @{sym}(i64 {v})");
                return Ok(r);
            }
            "range" => {
                if args.len() == 1 {
                    return self.gen_rangelist(&Expr::Int(0), &args[0], ctx, out);
                } else if args.len() == 2 {
                    return self.gen_rangelist(&args[0], &args[1], ctx, out);
                } else if args.len() == 3 {
                    self.need_call("lumen_range_step", 3);
                    let lo = self.gen_expr(&args[0], ctx, out)?;
                    let hi = self.gen_expr(&args[1], ctx, out)?;
                    let st = self.gen_expr(&args[2], ctx, out)?;
                    let r = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {r} = call i64 @lumen_range_step(i64 {lo}, i64 {hi}, i64 {st})"
                    );
                    return Ok(r);
                }
                return Err("range() takes 1, 2, or 3 args".into());
            }
            "enumerate" => {
                self.check_arity(&name, args.len(), 1)?;
                self.need_call("lumen_list_enumerate", 1);
                let v = self.gen_expr(&args[0], ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_list_enumerate(i64 {v})");
                return Ok(r);
            }
            "zip" => {
                self.check_arity(&name, args.len(), 2)?;
                self.need_call("lumen_list_zip", 2);
                let a = self.gen_expr(&args[0], ctx, out)?;
                let b = self.gen_expr(&args[1], ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_list_zip(i64 {a}, i64 {b})");
                return Ok(r);
            }
            "sum" | "min" | "max" | "abs" | "round" | "type" | "ord" | "chr" | "is_digit"
            | "is_alpha" | "is_space" | "likely" | "unlikely" => {
                self.check_arity(&name, args.len(), 1)?;
                let sym = match name.as_str() {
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
                    _ => "lumen_unlikely",
                };
                self.need_call(sym, 1);
                let v = self.gen_expr(&args[0], ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @{sym}(i64 {v})");
                return Ok(r);
            }
            "input" => {
                if args.len() > 1 {
                    return Err("function 'input' expects 0 or 1 argument(s)".into());
                }
                self.need_call("lumen_input", 1);
                self.need("lumen_nil", "i64 @lumen_nil()");
                let v = match args.first() {
                    Some(a) => self.gen_expr(a, ctx, out)?,
                    None => {
                        let n = self.vreg();
                        let _ = writeln!(out, "  {n} = call i64 @lumen_nil()");
                        n
                    }
                };
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_input(i64 {v})");
                return Ok(r);
            }
            "assert" => {
                self.check_arity(&name, args.len(), 1)?;
                self.need("lumen_assert", "void @lumen_assert(i64)");
                self.need("lumen_nil", "i64 @lumen_nil()");
                let v = self.gen_expr(&args[0], ctx, out)?;
                let _ = writeln!(out, "  call void @lumen_assert(i64 {v})");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            "handle_get" => {
                self.check_arity(&name, args.len(), 1)?;
                self.need("lumen_handle_get", "i64 @lumen_handle_get(i64)");
                let v = self.gen_expr(&args[0], ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_handle_get(i64 {v})");
                return Ok(r);
            }
            "handle_release" => {
                self.check_arity(&name, args.len(), 1)?;
                self.need(
                    "lumen_handle_release_val",
                    "i64 @lumen_handle_release_val(i64)",
                );
                let v = self.gen_expr(&args[0], ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(
                    out,
                    "  {r} = call i64 @lumen_handle_release_val(i64 {v})"
                );
                return Ok(r);
            }
            "drop" => {
                self.check_arity(&name, args.len(), 1)?;
                self.need("lumen_release", "void @lumen_release(i64)");
                self.need("lumen_nil", "i64 @lumen_nil()");
                let v = self.gen_expr(&args[0], ctx, out)?;
                let _ = writeln!(out, "  call void @lumen_release(i64 {v})");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            _ => {}
        }

        // struct constructor
        if self.structs.contains_key(&name) {
            return self.gen_struct(&name, args, ctx, out);
        }
        // FFI extern
        if let Some(ef) = self.externs.get(&name).cloned() {
            return self.gen_ffi(&name, &ef, args, ctx, out);
        }
        // user function (direct)
        if self.fns.contains_key(&name) {
            let f = self.fns.get(&name).expect("function checked above");
            self.check_arity(&name, args.len(), f.params.len())?;
            let fn_ptr_params: Vec<Option<String>> = if f.has_attr("nogc") {
                f.params
                    .iter()
                    .map(|p| matches!(p.ty, Type::FnPtr { .. }).then(|| p.name.clone()))
                    .collect()
            } else {
                Vec::new()
            };
            let sym = Self::sym(&name);
            let mut argvals = Vec::new();
            for (i, a) in args.iter().enumerate() {
                if let (Some(Some(pname)), Expr::Ident(target)) = (fn_ptr_params.get(i), a) {
                    if !ctx.locals.contains_key(target) {
                        if let Some(v) = self.nogc_fn_ptr_arg(&name, pname, target, ctx, out)? {
                            argvals.push(v);
                            continue;
                        }
                    }
                }
                argvals.push(self.gen_expr(a, ctx, out)?);
            }
            let sig = argvals
                .iter()
                .map(|v| format!("i64 {v}"))
                .collect::<Vec<_>>()
                .join(", ");
            // declare the user fn signature (all i64)
            let dsig = vec!["i64"; argvals.len()].join(", ");
            self.need(&sym, &format!("i64 @{sym}({dsig})"));
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @{sym}({sig})");
            return Ok(r);
        }
        Err(format!("undefined function '{name}'"))
    }

    /// A function named as the argument for a function-pointer parameter of a
    /// @nogc function: pass its native entry, boxed as an integer. A managed
    /// function has no such entry and could allocate, so it is a compile
    /// error. None when `target` is not a function (an ordinary value).
    fn nogc_fn_ptr_arg(
        &mut self,
        callee: &str,
        param: &str,
        target: &str,
        ctx: &Ctx,
        out: &mut String,
    ) -> Result<Option<String>, String> {
        let Some(tf) = self.fns.get(target) else {
            return Ok(None);
        };
        if !tf.has_attr("nogc") {
            return Err(format!(
                "cannot pass '{target}' to parameter '{param}' of @nogc fn '{callee}': '{target}' is not @nogc, so it may allocate; mark it @nogc (line {})",
                ctx.dbg_line
            ));
        }
        let native = Self::nogc_sym(target);
        let addr = self.vreg();
        let _ = writeln!(out, "  {addr} = ptrtoint ptr @{native} to i64");
        self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
        let boxed = self.vreg();
        let _ = writeln!(out, "  {boxed} = call i64 @lumen_from_int(i64 {addr})");
        Ok(Some(boxed))
    }

    fn gen_indirect(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        if args.len() > 12 {
            return Err("indirect call supports up to 12 explicit args".into());
        }
        let f = self.gen_expr(callee, ctx, out)?;
        let mut argvals = Vec::new();
        for a in args {
            argvals.push(self.gen_expr(a, ctx, out)?);
        }
        let n = argvals.len();
        if n <= 4 {
            let sym = format!("lumen_call{n}");
            self.need_call(&sym, n + 1);
            let mut parts = vec![format!("i64 {f}")];
            for v in &argvals {
                parts.push(format!("i64 {v}"));
            }
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @{sym}({})", parts.join(", "));
            return Ok(r);
        }
        self.need(
            "lumen_call_argv",
            "i64 @lumen_call_argv(i64, ptr, i64)",
        );
        let arr = self.vreg();
        let _ = writeln!(out, "  {arr} = alloca [{n} x i64], align 8");
        for (i, v) in argvals.iter().enumerate() {
            let ep = self.vreg();
            let _ = writeln!(
                out,
                "  {ep} = getelementptr inbounds [{n} x i64], ptr {arr}, i64 0, i64 {i}"
            );
            let _ = writeln!(out, "  store i64 {v}, ptr {ep}");
        }
        let r = self.vreg();
        let _ = writeln!(
            out,
            "  {r} = call i64 @lumen_call_argv(i64 {f}, ptr {arr}, i64 {n})"
        );
        Ok(r)
    }

    fn type_recv_kind(&self, ty: &Type) -> Option<RecvKind> {
        match ty {
            Type::Named(n) if self.structs.contains_key(n) => Some(RecvKind::Struct(n.clone())),
            Type::Named(n) if n == "list" => Some(RecvKind::List),
            Type::Named(n) if n == "map" => Some(RecvKind::Map),
            Type::Named(n) if n == "str" || n == "string" => Some(RecvKind::Str),
            _ => None,
        }
    }

    /// Conservative static receiver-kind inference. Returning None means "not
    /// proven"; callers must not guess in that case.
    fn infer_recv_kind(&self, e: &Expr, ctx: &Ctx) -> Option<RecvKind> {
        match e {
            Expr::SelfExpr => ctx.local_kinds.get("self").cloned(),
            Expr::Ident(n) => {
                if let Some(k) = ctx.local_kinds.get(n) {
                    return Some(k.clone());
                }
                match ctx.var_types.get(n) {
                    Some(Type::Ptr(inner)) => match &**inner {
                        Type::Named(sname) if self.cabi.get(sname).is_some() => {
                            Some(RecvKind::Struct(sname.clone()))
                        }
                        _ => None,
                    },
                    Some(Type::Named(sname)) if self.cabi.get(sname).is_some() => {
                        Some(RecvKind::Struct(sname.clone()))
                    }
                    _ => None,
                }
            }
            Expr::Cast {
                ty: Type::Ptr(inner),
                ..
            } => match &**inner {
                Type::Named(sname) if self.cabi.get(sname).is_some() => {
                    Some(RecvKind::Struct(sname.clone()))
                }
                _ => None,
            },
            Expr::List(_) | Expr::ListComp { .. } => Some(RecvKind::List),
            Expr::Map(_) => Some(RecvKind::Map),
            Expr::Str(_) | Expr::FStr(_) => Some(RecvKind::Str),
            Expr::Call { callee, .. } | Expr::NamedCall { callee, .. } => match &**callee {
                Expr::Ident(n) if self.structs.contains_key(n) => Some(RecvKind::Struct(n.clone())),
                // A declared return type is a contract; reuse it for calls to
                // ordinary functions. If the return is unannotated, stay
                // unknown rather than guessing.
                Expr::Ident(n) => self
                    .fns
                    .get(n)
                    .and_then(|f| self.type_recv_kind(&f.ret)),
                _ => None,
            },
            Expr::Field { obj, name } => {
                if let Some(RecvKind::Struct(sname)) = self.infer_recv_kind(obj, ctx) {
                    if let Some(sdef) = self.structs.get(&sname) {
                        if let Some(f) = sdef.fields.iter().find(|f| f.name == *name) {
                            return self.type_recv_kind(&f.ty);
                        }
                    }
                }
                None
            }
            Expr::Method { obj, name, .. } => {
                if let Some(RecvKind::Struct(sname)) = self.infer_recv_kind(obj, ctx) {
                    if let Some(m) = self.methods.get(&(sname, name.clone())) {
                        return self.type_recv_kind(&m.ret);
                    }
                }
                None
            }
            Expr::IfElse { then, els, .. } => {
                let a = self.infer_recv_kind(then, ctx);
                let b = self.infer_recv_kind(els, ctx);
                (a == b).then_some(a).flatten()
            }
            _ => None,
        }
    }

    fn user_method_candidates(&self, name: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .methods
            .keys()
            .filter(|(_, m)| m == name)
            .map(|(s, _)| s.clone())
            .collect();
        out.sort();
        out
    }

    fn keep_only_stable_local_kinds(
        before: &HashMap<String, RecvKind>,
        before_types: &HashMap<String, Type>,
        ctx: &mut Ctx,
    ) {
        // A variable that may have been reassigned or newly declared inside a
        // branch/loop no longer has a compile-time-proven kind/type.
        ctx.local_kinds
            .retain(|name, kind| before.get(name) == Some(kind));
        ctx.var_types
            .retain(|name, ty| before_types.get(name) == Some(&*ty));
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

    fn dyn_str(&mut self, s: &str) -> String {
        let (enc, n) = encode_cstr(s);
        let g = format!("@.dynstr{}", self.str_count);
        self.str_count += 1;
        let _ = writeln!(
            self.globals,
            "{g} = private unnamed_addr constant [{n} x i8] c\"{enc}\""
        );
        g
    }

    /// Emit the constant LumenDynTable for one call site. `names`, `arities`,
    /// `user_argcs` and `fns` are parallel arrays consumed by the C helper.
    fn dyn_table(&mut self, name: &str, candidates: &[String], nargs: usize) -> String {
        let idx = self.dyn_count;
        self.dyn_count += 1;
        let mstr = self.dyn_str(name);
        let mut names = Vec::new();
        let mut arities = Vec::new();
        let mut argcs = Vec::new();
        let mut fns = Vec::new();
        for s in candidates {
            names.push(self.dyn_str(s));
            let method = self.methods.get(&(s.clone(), name.to_string()));
            let arity = method
                .map(|m| m.params.len().saturating_sub(1))
                .unwrap_or(0);
            arities.push(format!("i32 {arity}"));
            let argc = match method.and_then(|m| crate::dispatch::plan_method_call(m, nargs)) {
                Some(DynPlan::Defaults(pad)) => (nargs + pad.len()) as i32,
                Some(DynPlan::Exact) => nargs as i32,
                _ => -1,
            };
            argcs.push(format!("i32 {argc}"));
            let sym = Self::msym(s, name);
            let dsig = vec!["i64"; arity + 1].join(", ");
            self.need(&sym, &format!("i64 @{sym}({dsig})"));
            fns.push(format!("ptr @{sym}"));
        }
        let n = candidates.len();
        let _ = writeln!(
            self.globals,
            "@.dyn.names{idx} = private unnamed_addr constant [{n} x ptr] [{}]",
            names.iter().map(|s| format!("ptr {s}")).collect::<Vec<_>>().join(", ")
        );
        let _ = writeln!(
            self.globals,
            "@.dyn.arities{idx} = private unnamed_addr constant [{n} x i32] [{}]",
            arities.join(", ")
        );
        let _ = writeln!(
            self.globals,
            "@.dyn.argcs{idx} = private unnamed_addr constant [{n} x i32] [{}]",
            argcs.join(", ")
        );
        let _ = writeln!(
            self.globals,
            "@.dyn.fns{idx} = private unnamed_addr constant [{n} x ptr] [{}]",
            fns.join(", ")
        );
        let _ = writeln!(
            self.globals,
            "@.dyn.tbl{idx} = private unnamed_addr constant %LumenDynTable {{ i32 {n}, ptr {mstr}, ptr @.dyn.names{idx}, ptr @.dyn.arities{idx}, ptr @.dyn.argcs{idx}, ptr @.dyn.fns{idx} }}"
        );
        format!("@.dyn.tbl{idx}")
    }

    fn gen_dyn_method(
        &mut self,
        obj: &Expr,
        name: &str,
        args: &[Expr],
        candidates: &[String],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        // Receiver first, then arguments: the interpreter evaluates in that
        // order and each expression may have side effects.
        let recv = self.gen_expr(obj, ctx, out)?;
        let mut argv = Vec::new();
        for a in args {
            argv.push(self.gen_expr(a, ctx, out)?);
        }
        let n = argv.len();
        let plans = self.dyn_plans(name, n, candidates);
        let table = self.dyn_table(name, candidates, n);
        let fallback = match crate::dispatch::dyn_builtin(name, n) {
            Some(sym) => {
                let sig = vec!["i64"; n + 1].join(", ");
                self.need(sym, &format!("i64 @{sym}({sig})"));
                format!("ptr @{sym}")
            }
            None => "ptr null".to_string(),
        };
        let r = self.vreg();

        // Fixed-arity helpers are cheaper for the common 0-3 argument call.
        if n <= 3 && plans.iter().all(|p| matches!(p, DynPlan::Exact)) {
            let decl = match n {
                0 => "i64 @lumen_dyn0(i64, ptr, ptr)",
                1 => "i64 @lumen_dyn1(i64, ptr, ptr, i64)",
                2 => "i64 @lumen_dyn2(i64, ptr, ptr, i64, i64)",
                _ => "i64 @lumen_dyn3(i64, ptr, ptr, i64, i64, i64)",
            };
            self.need(&format!("lumen_dyn{n}"), decl);
            let mut callargs = vec![format!("i64 {recv}"), format!("ptr {table}"), fallback];
            for v in &argv {
                callargs.push(format!("i64 {v}"));
            }
            let _ = writeln!(
                out,
                "  {r} = call i64 @lumen_dyn{n}({})",
                callargs.join(", ")
            );
            return Ok(r);
        }

        // Vector ABI: also used when a candidate needs literal default padding.
        let bi = if n == 0 {
            "ptr null".to_string()
        } else {
            let slot = self.vreg();
            let _ = writeln!(out, "  {slot} = alloca [{n} x i64]");
            for (i, v) in argv.iter().enumerate() {
                let ep = self.vreg();
                let _ = writeln!(
                    out,
                    "  {ep} = getelementptr [{n} x i64], ptr {slot}, i64 0, i64 {i}"
                );
                let _ = writeln!(out, "  store i64 {v}, ptr {ep}");
            }
            format!("ptr {slot}")
        };

        let mut user_ptrs = Vec::new();
        for plan in &plans {
            match plan {
                DynPlan::Exact => user_ptrs.push(bi.clone()),
                DynPlan::ArityError => user_ptrs.push("ptr null".to_string()),
                DynPlan::Defaults(pad) => {
                    let need = n + pad.len();
                    let slot = self.vreg();
                    let _ = writeln!(out, "  {slot} = alloca [{need} x i64]");
                    for (j, v) in argv.iter().enumerate() {
                        let ep = self.vreg();
                        let _ = writeln!(
                            out,
                            "  {ep} = getelementptr [{need} x i64], ptr {slot}, i64 0, i64 {j}"
                        );
                        let _ = writeln!(out, "  store i64 {v}, ptr {ep}");
                    }
                    for (k, d) in pad.iter().enumerate() {
                        let dv = self.gen_expr(d, ctx, out)?;
                        let j = n + k;
                        let ep = self.vreg();
                        let _ = writeln!(
                            out,
                            "  {ep} = getelementptr [{need} x i64], ptr {slot}, i64 0, i64 {j}"
                        );
                        let _ = writeln!(out, "  store i64 {dv}, ptr {ep}");
                    }
                    user_ptrs.push(format!("ptr {slot}"));
                }
            }
        }

        let k = candidates.len();
        let ups = self.vreg();
        let _ = writeln!(out, "  {ups} = alloca [{k} x ptr]");
        for (i, p) in user_ptrs.iter().enumerate() {
            let ep = self.vreg();
            let _ = writeln!(
                out,
                "  {ep} = getelementptr [{k} x ptr], ptr {ups}, i64 0, i64 {i}"
            );
            let _ = writeln!(out, "  store {p}, ptr {ep}");
        }

        self.need(
            "lumen_dynv",
            "i64 @lumen_dynv(i64, ptr, ptr, i32, ptr, ptr)",
        );
        let _ = writeln!(
            out,
            "  {r} = call i64 @lumen_dynv(i64 {recv}, ptr {table}, {fallback}, i32 {n}, {bi}, ptr {ups})"
        );
        Ok(r)
    }

    fn gen_mem_ptr(&mut self, addr: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
        let av = self.gen_expr(addr, ctx, out)?;
        let raw_addr = self.unbox_int(&av, out);
        let p = self.vreg();
        let _ = writeln!(out, "  {p} = inttoptr i64 {raw_addr} to ptr");
        Ok(p)
    }

    fn gen_mem_int_arg(
        &mut self,
        e: &Expr,
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        if self.known_int(e, ctx) {
            self.eval_int(e, ctx, out)
        } else {
            let v = self.gen_expr(e, ctx, out)?;
            Ok(self.unbox_int(&v, out))
        }
    }

    fn gen_mem_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        match name {
            "alloc" | "realloc" | "free" | "cmp" | "alloc_aligned" | "free_aligned"
            | "virtual_alloc" | "virtual_free" | "protect" | "mmap_ro" | "mmap_rw"
            | "mmap_size" | "munmap" => {
                let mut argvals = Vec::with_capacity(args.len());
                for a in args {
                    argvals.push(self.gen_expr(a, ctx, out)?);
                }
                let sym = format!("lumen_mem_{name}");
                self.need_call(&sym, argvals.len());
                let sig = argvals
                    .iter()
                    .map(|v| format!("i64 {v}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @{sym}({sig})");
                return Ok(r);
            }
            "zero" => {
                let dp = self.gen_mem_ptr(&args[0], ctx, out)?;
                let n = self.gen_mem_int_arg(&args[1], ctx, out)?;
                let pos = self.vreg();
                let _ = writeln!(out, "  {pos} = icmp sgt i64 {n}, 0");
                let sz = self.vreg();
                let _ = writeln!(out, "  {sz} = select i1 {pos}, i64 {n}, i64 0");
                self.need(
                    "llvm.memset.p0.i64",
                    "void @llvm.memset.p0.i64(ptr, i8, i64, i1)",
                );
                let _ = writeln!(
                    out,
                    "  call void @llvm.memset.p0.i64(ptr {dp}, i8 0, i64 {sz}, i1 false)"
                );
                self.need("lumen_nil", "i64 @lumen_nil()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            "ptr_add" => {
                let bv = self.gen_expr(&args[0], ctx, out)?;
                let base = self.unbox_int(&bv, out);
                let off = self.gen_mem_int_arg(&args[1], ctx, out)?;
                let sum = self.vreg();
                let _ = writeln!(out, "  {sum} = add i64 {base}, {off}");
                return Ok(self.box_int(&sum, out));
            }
            "ptr_sub" => {
                let av = self.gen_expr(&args[0], ctx, out)?;
                let bv = self.gen_expr(&args[1], ctx, out)?;
                let a_raw = self.unbox_int(&av, out);
                let b_raw = self.unbox_int(&bv, out);
                let diff = self.vreg();
                let _ = writeln!(out, "  {diff} = sub i64 {a_raw}, {b_raw}");
                return Ok(self.box_int(&diff, out));
            }
            "null" => return Ok("9221401712017801216".to_string()),
            "fence" => {
                out.push_str("  fence seq_cst\n");
                self.need("lumen_nil", "i64 @lumen_nil()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            "copy" => {
                let dp = self.gen_mem_ptr(&args[0], ctx, out)?;
                let sp = self.gen_mem_ptr(&args[1], ctx, out)?;
                let n = self.gen_mem_int_arg(&args[2], ctx, out)?;
                let pos = self.vreg();
                let _ = writeln!(out, "  {pos} = icmp sgt i64 {n}, 0");
                let sz = self.vreg();
                let _ = writeln!(out, "  {sz} = select i1 {pos}, i64 {n}, i64 0");
                self.need(
                    "llvm.memmove.p0.p0.i64",
                    "void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1)",
                );
                let _ = writeln!(
                    out,
                    "  call void @llvm.memmove.p0.p0.i64(ptr {dp}, ptr {sp}, i64 {sz}, i1 false)"
                );
                self.need("lumen_nil", "i64 @lumen_nil()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            "set" => {
                let dp = self.gen_mem_ptr(&args[0], ctx, out)?;
                let b = self.gen_mem_int_arg(&args[1], ctx, out)?;
                let n = self.gen_mem_int_arg(&args[2], ctx, out)?;
                let b8 = self.vreg();
                let _ = writeln!(out, "  {b8} = trunc i64 {b} to i8");
                let pos = self.vreg();
                let _ = writeln!(out, "  {pos} = icmp sgt i64 {n}, 0");
                let sz = self.vreg();
                let _ = writeln!(out, "  {sz} = select i1 {pos}, i64 {n}, i64 0");
                self.need(
                    "llvm.memset.p0.i64",
                    "void @llvm.memset.p0.i64(ptr, i8, i64, i1)",
                );
                let _ = writeln!(
                    out,
                    "  call void @llvm.memset.p0.i64(ptr {dp}, i8 {b8}, i64 {sz}, i1 false)"
                );
                self.need("lumen_nil", "i64 @lumen_nil()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
                return Ok(r);
            }
            _ => {}
        }

        if let Some(ty) = name
            .strip_prefix("vread_")
            .or_else(|| name.strip_prefix("read_"))
        {
            let volatile = name.starts_with("vread_");
            let vol = if volatile { " volatile" } else { "" };
            let align = if volatile { "" } else { ", align 1" };
            let p = self.gen_mem_ptr(&args[0], ctx, out)?;
            self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
            let r = self.vreg();
            match ty {
                "i8" | "u8" => {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} i8, ptr {p}{align}");
                    let x = self.vreg();
                    let op = if ty == "i8" { "sext" } else { "zext" };
                    let _ = writeln!(out, "  {x} = {op} i8 {v} to i64");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {x})");
                }
                "i16" | "u16" => {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} i16, ptr {p}{align}");
                    let x = self.vreg();
                    let op = if ty == "i16" { "sext" } else { "zext" };
                    let _ = writeln!(out, "  {x} = {op} i16 {v} to i64");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {x})");
                }
                "i32" | "u32" => {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} i32, ptr {p}{align}");
                    let x = self.vreg();
                    let op = if ty == "i32" { "sext" } else { "zext" };
                    let _ = writeln!(out, "  {x} = {op} i32 {v} to i64");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {x})");
                }
                "i64" | "u64" => {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} i64, ptr {p}{align}");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {v})");
                }
                "ptr" => {
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} i64, ptr {p}{align}");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {v})");
                }
                "f32" => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} float, ptr {p}{align}");
                    let d = self.vreg();
                    let _ = writeln!(out, "  {d} = fpext float {v} to double");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {d})");
                }
                "f64" => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    let v = self.vreg();
                    let _ = writeln!(out, "  {v} = load{vol} double, ptr {p}{align}");
                    let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {v})");
                }
                _ => return Err(format!("native mem: no fn '{name}'")),
            }
            return Ok(r);
        }

        if let Some(ty) = name
            .strip_prefix("vwrite_")
            .or_else(|| name.strip_prefix("write_"))
        {
            let volatile = name.starts_with("vwrite_");
            let vol = if volatile { " volatile" } else { "" };
            let align = if volatile { "" } else { ", align 1" };
            let p = self.gen_mem_ptr(&args[0], ctx, out)?;
            let val = self.gen_expr(&args[1], ctx, out)?;
            match ty {
                "i8" | "u8" => {
                    self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                    let n = self.vreg();
                    let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {val})");
                    let t = self.vreg();
                    let _ = writeln!(out, "  {t} = trunc i64 {n} to i8");
                    let _ = writeln!(out, "  store{vol} i8 {t}, ptr {p}{align}");
                }
                "i16" | "u16" => {
                    self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                    let n = self.vreg();
                    let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {val})");
                    let t = self.vreg();
                    let _ = writeln!(out, "  {t} = trunc i64 {n} to i16");
                    let _ = writeln!(out, "  store{vol} i16 {t}, ptr {p}{align}");
                }
                "i32" | "u32" => {
                    self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                    let n = self.vreg();
                    let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {val})");
                    let t = self.vreg();
                    let _ = writeln!(out, "  {t} = trunc i64 {n} to i32");
                    let _ = writeln!(out, "  store{vol} i32 {t}, ptr {p}{align}");
                }
                "i64" | "u64" => {
                    self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                    let n = self.vreg();
                    let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {val})");
                    let _ = writeln!(out, "  store{vol} i64 {n}, ptr {p}{align}");
                }
                "ptr" => {
                    self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                    let n = self.vreg();
                    let _ = writeln!(out, "  {n} = call i64 @lumen_to_int(i64 {val})");
                    let _ = writeln!(out, "  store{vol} i64 {n}, ptr {p}{align}");
                }
                "f32" => {
                    self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                    let d = self.vreg();
                    let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {val})");
                    let f = self.vreg();
                    let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                    let _ = writeln!(out, "  store{vol} float {f}, ptr {p}{align}");
                }
                "f64" => {
                    self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                    let d = self.vreg();
                    let _ = writeln!(out, "  {d} = call double @lumen_export_f64(i64 {val})");
                    let _ = writeln!(out, "  store{vol} double {d}, ptr {p}{align}");
                }
                _ => return Err(format!("native mem: no fn '{name}'")),
            }
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }

        Err(format!("native mem: no fn '{name}'"))
    }

    fn gen_atomic_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        if matches!(name, "fence" | "fence_seq_cst") {
            out.push_str("  fence seq_cst\n");
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        if name == "fence_acquire" {
            out.push_str("  fence acquire\n");
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        if name == "fence_release" {
            out.push_str("  fence release\n");
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        let is32 = name.ends_with("_u32") || name.ends_with("_i32");
        let is_unsigned = name.ends_with("_u32") || name.ends_with("_u64");
        let llty = if is32 { "i32" } else { "i64" };
        let align = if is32 { 4 } else { 8 };
        let p = self.gen_mem_ptr(&args[0], ctx, out)?;
        if name.starts_with("load_") {
            let v = self.vreg();
            let _ = writeln!(out, "  {v} = load atomic {llty}, ptr {p} acquire, align {align}");
            let r64 = if is32 {
                let x = self.vreg();
                let ext = if is_unsigned { "zext" } else { "sext" };
                let _ = writeln!(out, "  {x} = {ext} i32 {v} to i64");
                x
            } else {
                v
            };
            return Ok(self.box_int(&r64, out));
        }
        if name.starts_with("store_") {
            let v64 = self.gen_mem_int_arg(&args[1], ctx, out)?;
            let sv = if is32 {
                let t = self.vreg();
                let _ = writeln!(out, "  {t} = trunc i64 {v64} to i32");
                t
            } else {
                v64
            };
            let _ = writeln!(out, "  store atomic {llty} {sv}, ptr {p} release, align {align}");
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        if name.starts_with("cas_") {
            let e64 = self.gen_mem_int_arg(&args[1], ctx, out)?;
            let d64 = self.gen_mem_int_arg(&args[2], ctx, out)?;
            let (ev, dv) = if is32 {
                let t1 = self.vreg();
                let t2 = self.vreg();
                let _ = writeln!(out, "  {t1} = trunc i64 {e64} to i32");
                let _ = writeln!(out, "  {t2} = trunc i64 {d64} to i32");
                (t1, t2)
            } else {
                (e64, d64)
            };
            let pair = self.vreg();
            let ok = self.vreg();
            let _ = writeln!(
                out,
                "  {pair} = cmpxchg ptr {p}, {llty} {ev}, {llty} {dv} seq_cst seq_cst, align {align}"
            );
            let _ = writeln!(out, "  {ok} = extractvalue {{ {llty}, i1 }} {pair}, 1");
            return Ok(self.box_bool(&ok, out));
        }
        let op = if name.starts_with("xchg_") {
            "xchg"
        } else if name.starts_with("add_") || name.starts_with("fetch_add_") {
            "add"
        } else if name.starts_with("sub_") || name.starts_with("fetch_sub_") {
            "sub"
        } else if name.starts_with("fetch_and_") {
            "and"
        } else if name.starts_with("fetch_or_") {
            "or"
        } else if name.starts_with("fetch_xor_") {
            "xor"
        } else {
            return Err(format!("native atomic: no fn '{name}'"));
        };
        let v64 = self.gen_mem_int_arg(&args[1], ctx, out)?;
        let av = if is32 {
            let t = self.vreg();
            let _ = writeln!(out, "  {t} = trunc i64 {v64} to i32");
            t
        } else {
            v64
        };
        let old = self.vreg();
        let _ = writeln!(
            out,
            "  {old} = atomicrmw {op} ptr {p}, {llty} {av} seq_cst, align {align}"
        );
        let r64 = if is32 {
            let x = self.vreg();
            let ext = if is_unsigned { "zext" } else { "sext" };
            let _ = writeln!(out, "  {x} = {ext} i32 {old} to i64");
            x
        } else {
            old
        };
        Ok(self.box_int(&r64, out))
    }

    fn gen_method(
        &mut self,
        obj: &Expr,
        name: &str,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        // module function call: math.sqrt(x), os.read(p), ...
        if let Expr::Ident(m) = obj {
            if crate::builtins::is_module(m)
                && !ctx.locals.contains_key(m)
                && !ctx.raw_slots.contains(m)
                && !self.statics.contains_key(m)
            {
                let bf = crate::builtins::lookup(m, name)
                    .ok_or_else(|| crate::builtins::unknown_module_fn(m, name))?;
                if !crate::builtins::accepts_arity(m, name, bf.arity, args.len()) {
                    self.check_arity(&format!("{m}.{name}"), args.len(), bf.arity as usize)?;
                }
                let builtin_symbol = if m == "cffi" && name == "callback" && args.len() == 2 {
                    "lumen_cb_register_typed"
                } else { bf.symbol };
                if m == "mem" {
                    return self.gen_mem_call(name, args, ctx, out);
                }
                if m == "atomic" {
                    return self.gen_atomic_call(name, args, ctx, out);
                }
                let mut argvals = Vec::new();
                for a in args {
                    argvals.push(self.gen_expr(a, ctx, out)?);
                }
                self.need_call(builtin_symbol, argvals.len());
                let sig = argvals
                    .iter()
                    .map(|v| format!("i64 {v}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @{}({sig})", builtin_symbol);
                return Ok(r);
            }
            // struct method on a typed receiver is handled generically below via
            // user method symbols when obj is a known struct instance. The MVP
            // resolves struct methods through field/lookup at runtime is not
            // available, so we support the explicit lm_Struct__method only when
            // the receiver type is statically a struct name (ctor result). For
            // dynamic receivers we fall through to builtin obj-methods.
        }

        // Resolve user methods only for struct receivers (or a single provable
        // candidate when the receiver kind is unknown). Builtin methods belong
        // to list/map/string receivers; a user method with the same name must
        // not hijack them. Ambiguity is a compile error, never HashMap order.
        let recv_kind = self.infer_recv_kind(obj, ctx);
        let candidates = self.user_method_candidates(name);
        // P3-02 Stage B: an unproven receiver with user candidates dispatches on
        // the runtime value's type tag (struct name vs builtin). The static path
        // below stays untouched for proven receivers.
        if recv_kind.is_none()
            && !candidates.is_empty()
            && args.len() <= crate::dispatch::DYN_MAX_ARGS
            && self.dyn_eligible(name, args.len(), &candidates)
        {
            return self.gen_dyn_method(obj, name, args, &candidates, ctx, out);
        }
        let user_sname = match &recv_kind {
            Some(RecvKind::Struct(sname)) => {
                if self
                    .methods
                    .contains_key(&(sname.clone(), name.to_string()))
                {
                    Some(sname.clone())
                } else {
                    let hint = crate::interp::closest_name(
                        name,
                        self.methods
                            .keys()
                            .filter(|(s, _)| s == sname)
                            .map(|(_, m)| m.as_str()),
                    );
                    return Err(match hint {
                        Some(h) => format!("struct '{sname}' has no method '{name}'; did you mean '{h}'?"),
                        None => format!("struct '{sname}' has no method '{name}'"),
                    });
                }
            }
            Some(RecvKind::List | RecvKind::Map | RecvKind::Str) => None,
            None => crate::dispatch::resolve_unknown(name, args.len(), &candidates)?,
        };
        if let Some(sname) = user_sname {
            let method = self
                .methods
                .get(&(sname.clone(), name.to_string()))
                .ok_or_else(|| format!("unknown method '{name}'"))?;
            let call_args = crate::dispatch::pad_method_args(method, args)?;
            self.check_arity(name, call_args.len() + 1, method.params.len())?;
            let recv = self.gen_expr(obj, ctx, out)?;
            let mut argvals = vec![recv];
            for a in &call_args {
                argvals.push(self.gen_expr(a, ctx, out)?);
            }
            let sym = Self::msym(&sname, name);
            let dsig = vec!["i64"; argvals.len()].join(", ");
            self.need(&sym, &format!("i64 @{sym}({dsig})"));
            let sig = argvals
                .iter()
                .map(|v| format!("i64 {v}"))
                .collect::<Vec<_>>()
                .join(", ");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @{sym}({sig})");
            return Ok(r);
        }

        // `get`: 1-arg -> lumen_map_get(map,key); 2-arg -> lumen_map_get_or(map,key,dflt).
        if name == "get" {
            if !(1..=2).contains(&args.len()) {
                return Err(format!(
                    "method 'get' expects 1 or 2 argument(s), got {}",
                    args.len()
                ));
            }
            let recv = self.gen_expr(obj, ctx, out)?;
            let mut argvals = vec![recv];
            for a in args {
                argvals.push(self.gen_expr(a, ctx, out)?);
            }
            let sym = if args.len() == 2 {
                "lumen_map_get_or"
            } else {
                "lumen_map_get"
            };
            self.need_call(sym, argvals.len());
            let sig = argvals
                .iter()
                .map(|v| format!("i64 {v}"))
                .collect::<Vec<_>>()
                .join(", ");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @{sym}({sig})");
            return Ok(r);
        }

        // built-in object methods (list/str/map): map to runtime helpers.
        // `len` is special: returns a raw int that must be boxed via from_int.
        if name == "len" && args.is_empty() {
            self.need("lumen_len", "i64 @lumen_len(i64)");
            self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
            let recv = self.gen_expr(obj, ctx, out)?;
            let n = self.vreg();
            let _ = writeln!(out, "  {n} = call i64 @lumen_len(i64 {recv})");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {n})");
            return Ok(r);
        }
        if name == "len" {
            return Err(format!(
                "method 'len' expects 0 argument(s), got {}",
                args.len()
            ));
        }

        // List mutators return void in the runtime ABI. Lower push one element
        // at a time because the language accepts its variadic form.
        if name == "push" {
            self.need("lumen_list_push", "void @lumen_list_push(i64, i64)");
            let recv = self.gen_expr(obj, ctx, out)?;
            let recvslot = self.vreg();
            let _ = writeln!(out, "  {recvslot} = alloca i64");
            let _ = writeln!(out, "  store i64 {recv}, ptr {recvslot}");
            for a in args {
                let v = self.gen_expr(a, ctx, out)?;
                let current = self.vreg();
                let _ = writeln!(out, "  {current} = load i64, ptr {recvslot}");
                let _ = writeln!(out, "  call void @lumen_list_push(i64 {current}, i64 {v})");
            }
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        if name == "reverse" || name == "sort" {
            self.check_arity(name, args.len(), 0)?;
            let sym = if name == "reverse" {
                "lumen_list_reverse"
            } else {
                "lumen_list_sort"
            };
            self.need(sym, &format!("void @{sym}(i64)"));
            let recv = self.gen_expr(obj, ctx, out)?;
            let _ = writeln!(out, "  call void @{sym}(i64 {recv})");
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        if name == "insert" {
            self.check_arity(name, args.len(), 2)?;
            self.need(
                "lumen_list_insert",
                "void @lumen_list_insert(i64, i64, i64)",
            );
            self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
            let recv = self.gen_expr(obj, ctx, out)?;
            let recvslot = self.vreg();
            let _ = writeln!(out, "  {recvslot} = alloca i64");
            let _ = writeln!(out, "  store i64 {recv}, ptr {recvslot}");
            let idx_boxed = self.gen_expr(&args[0], ctx, out)?;
            let idx = self.vreg();
            let _ = writeln!(out, "  {idx} = call i64 @lumen_to_int(i64 {idx_boxed})");
            let value = self.gen_expr(&args[1], ctx, out)?;
            let current = self.vreg();
            let _ = writeln!(out, "  {current} = load i64, ptr {recvslot}");
            let _ = writeln!(
                out,
                "  call void @lumen_list_insert(i64 {current}, i64 {idx}, i64 {value})"
            );
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }
        let recv = self.gen_expr(obj, ctx, out)?;
        if let Some((sym, n)) = builtin_method(name, args.len()) {
            // special: len/count return int -> already boxed by helper variants
            self.need_call(sym, n);
            let mut argvals = vec![recv];
            for a in args {
                argvals.push(self.gen_expr(a, ctx, out)?);
            }
            let sig = argvals
                .iter()
                .map(|v| format!("i64 {v}"))
                .collect::<Vec<_>>()
                .join(", ");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @{sym}({sig})");
            return Ok(r);
        }
        Err(format!("unknown method '{name}'"))
    }

    // Named-argument call: only valid for struct construction (Point(x=3,y=4)).
    // Fields are evaluated in the order the call writes them, not in declaration
    // order: a field value may change what a later one reads.
    fn gen_ncall(
        &mut self,
        callee: &Expr,
        args: &[(String, Expr)],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let name = match callee {
            Expr::Ident(n) => n.clone(),
            _ => return Err("a constructor call must name a struct type".into()),
        };
        let sdef = self
            .structs
            .get(&name)
            .cloned()
            .ok_or(format!("no struct type named '{name}'"))?;
        for (field, _) in args {
            if !sdef.fields.iter().any(|declared| declared.name == *field) {
                return Err(format!("no field '{}' on struct '{}'", field, name));
            }
            if args.iter().filter(|(f, _)| f == field).count() > 1 {
                return Err(format!("duplicate field '{}' on struct '{}'", field, name));
            }
        }
        let given: Vec<(&str, &Expr)> = args.iter().map(|(n, e)| (n.as_str(), e)).collect();
        self.gen_struct_fields(&name, &given, ctx, out)
    }

    fn gen_struct(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let sdef = self.structs.get(name).cloned().ok_or("unknown struct")?;
        if args.len() > sdef.fields.len() {
            return Err(format!(
                "too many arguments for struct '{name}': it has {} field(s) but {} were given",
                sdef.fields.len(),
                args.len()
            ));
        }
        let given: Vec<(&str, &Expr)> = sdef.fields.iter().map(|f| f.name.as_str()).zip(args).collect();
        self.gen_struct_fields(name, &given, ctx, out)
    }

    /// Build a struct, setting each given field in turn. Fields left out are nil.
    fn gen_struct_fields(
        &mut self,
        name: &str,
        given: &[(&str, &Expr)],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let sdef = self.structs.get(name).cloned().ok_or("unknown struct")?;
        // arena-allocate when this ctor initializes a non-escaping local. Clear
        // arena_now first so field-value sub-expressions stay on the heap.
        let arena = ctx.arena_now;
        ctx.arena_now = false;
        let ctor = if arena {
            "lumen_struct_new_arena"
        } else {
            "lumen_struct_new"
        };
        self.need(ctor, &format!("i64 @{ctor}(ptr, i64, ptr)"));
        self.need("lumen_struct_set", "void @lumen_struct_set(i64, ptr, i64)");
        let nfields = sdef.fields.len();
        // The field-names array MUST outlive this call: lumen_struct_new stores
        // the pointer without copying (rt.c). A stack alloca would dangle once we
        // return (crashes at -O0). So emit a module-level global array of name
        // constants, exactly like the asm backend's .rodata field tables.
        let names: Vec<String> = sdef.fields.iter().map(|f| f.name.clone()).collect();
        let arr = self.field_globals(name, &names);
        let nm = self.add_str(name);
        let np = self.vreg();
        let _ = writeln!(out, "  {np} = {nm}");
        let sv = self.vreg();
        let _ = writeln!(
            out,
            "  {sv} = call i64 @{ctor}(ptr {np}, i64 {nfields}, ptr {arr})"
        );
        let svslot = self.vreg();
        let _ = writeln!(out, "  {svslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {sv}, ptr {svslot}");
        for (field, value) in given {
            let v = self.gen_expr(value, ctx, out)?;
            let g = self.add_str(field);
            let fp = self.vreg();
            let _ = writeln!(out, "  {fp} = {g}");
            let s = self.vreg();
            let _ = writeln!(out, "  {s} = load i64, ptr {svslot}");
            let _ = writeln!(
                out,
                "  call void @lumen_struct_set(i64 {s}, ptr {fp}, i64 {v})"
            );
        }
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = load i64, ptr {svslot}");
        Ok(r)
    }

    // Emit (once per struct) a module-level `[N x ptr]` global holding pointers
    // to each field-name C-string constant. Returns the global symbol, usable
    // directly as a `ptr` arg. Lives for the whole program, so lumen_struct_new
    // can keep the pointer.
    fn field_globals(&mut self, sname: &str, names: &[String]) -> String {
        let gsym = format!("@.fields.{}", sanitize(sname));
        if self.declared.insert(gsym.clone()) {
            // each name needs a private string constant
            // The same string globals that field reads and writes pass:
            // the runtime matches names by pointer before it compares text.
            let mut elems = Vec::new();
            for nm in names {
                let sg = self.str_global(nm);
                elems.push(format!("ptr {sg}"));
            }
            let n = names.len();
            let _ = writeln!(
                self.globals,
                "{gsym} = private unnamed_addr constant [{n} x ptr] [{}]",
                elems.join(", ")
            );
        }
        gsym
    }

    fn gen_closure(
        &mut self,
        fn_name: &str,
        captures: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let f = self
            .fns
            .get(fn_name)
            .cloned()
            .ok_or(format!("unknown closure '{fn_name}'"))?;
        let total = f.params.len();
        let ncap = captures.len();
        let user_arity = total - ncap;
        let sym = Self::sym(fn_name);
        // ensure the fn is declared (it's defined elsewhere in this module)
        let dsig = vec!["i64"; total].join(", ");
        self.need(&sym, &format!("i64 @{sym}({dsig})"));
        self.need("lumen_closure_new", "i64 @lumen_closure_new(ptr, i64, i64)");
        self.need(
            "lumen_closure_set_cap",
            "void @lumen_closure_set_cap(i64, i64, i64)",
        );
        let clo = self.vreg();
        let _ = writeln!(
            out,
            "  {clo} = call i64 @lumen_closure_new(ptr @{sym}, i64 {user_arity}, i64 {ncap})"
        );
        let cslot = self.vreg();
        let _ = writeln!(out, "  {cslot} = alloca i64");
        let _ = writeln!(out, "  store i64 {clo}, ptr {cslot}");
        for (i, cap) in captures.iter().enumerate() {
            let v = self.gen_expr(cap, ctx, out)?;
            let c = self.vreg();
            let _ = writeln!(out, "  {c} = load i64, ptr {cslot}");
            let _ = writeln!(
                out,
                "  call void @lumen_closure_set_cap(i64 {c}, i64 {i}, i64 {v})"
            );
        }
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = load i64, ptr {cslot}");
        Ok(r)
    }

    fn gen_ffi(
        &mut self,
        _name: &str,
        ef: &ExternFn,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        if ef.is_variadic {
            if args.len() < ef.params.len() {
                return Err(format!(
                    "{} expects at least {} argument(s), got {}",
                    ef.name,
                    ef.params.len(),
                    args.len()
                ));
            }
        } else {
            self.check_arity(&ef.name, args.len(), ef.params.len())?;
        }
        let ret_struct = match &ef.ret {
            Type::Named(n) => self.cabi.get(n),
            _ => None,
        };
        let ret_struct_sz = ret_struct.map(|cs| cs.size);
        // None for a struct returned through a hidden pointer.
        let ret_struct_ty = ret_struct
            .and_then(|cs| crate::struct_abi::return_type(&self.target_triple, cs, &self.cabi));
        let sret_sz = ret_struct_sz.filter(|_| ret_struct_ty.is_none());
        let mut placer = crate::struct_abi::ArgPlacer::new(&self.target_triple, sret_sz.is_some());
        let mut param_lltys: Vec<String> = Vec::with_capacity(args.len() + 1);
        let mut call_args: Vec<String> = Vec::with_capacity(args.len() + 1);
        let sret_reg = if let Some(sz) = sret_sz {
            let sr = self.vreg();
            let arr_sz = sz.max(1);
            let _ = writeln!(out, "  {sr} = alloca [{arr_sz} x i8], align 8");
            param_lltys.push(format!("ptr sret([{arr_sz} x i8])"));
            call_args.push(format!("ptr sret([{arr_sz} x i8]) {sr}"));
            Some((sr, sz))
        } else {
            None
        };
        for (i, a) in args.iter().enumerate() {
            let av = self.gen_expr(a, ctx, out)?;
            let (llty, reg): (String, String) = if let Some(p) = ef.params.get(i) {
                match &p.ty {
                    Type::Named(n) if n == "f16" => {
                        self.need("lumen_ffi_argf32", "i64 @lumen_ffi_argf32(i64)");
                        self.need("lumen_raw_f32_to_f16", "i16 @lumen_raw_f32_to_f16(float)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argf32(i64 {av})");
                        let bits = self.vreg();
                        let _ = writeln!(out, "  {bits} = trunc i64 {raw} to i32");
                        let f = self.vreg();
                        let _ = writeln!(out, "  {f} = bitcast i32 {bits} to float");
                        let h = self.vreg();
                        let _ = writeln!(out, "  {h} = call i16 @lumen_raw_f32_to_f16(float {f})");
                        ("i16".into(), h)
                    }
                    Type::Named(n) if n == "bf16" => {
                        self.need("lumen_ffi_argf32", "i64 @lumen_ffi_argf32(i64)");
                        self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argf32(i64 {av})");
                        let bits = self.vreg();
                        let _ = writeln!(out, "  {bits} = trunc i64 {raw} to i32");
                        let f = self.vreg();
                        let _ = writeln!(out, "  {f} = bitcast i32 {bits} to float");
                        let h = self.vreg();
                        let _ = writeln!(out, "  {h} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                        ("i16".into(), h)
                    }
                    Type::Named(n) if n == "f32" => {
                        self.need("lumen_ffi_argf32", "i64 @lumen_ffi_argf32(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argf32(i64 {av})");
                        let bits = self.vreg();
                        let _ = writeln!(out, "  {bits} = trunc i64 {raw} to i32");
                        let f = self.vreg();
                        let _ = writeln!(out, "  {f} = bitcast i32 {bits} to float");
                        ("float".into(), f)
                    }
                    Type::Named(n) if n == "f64" => {
                        self.need("lumen_ffi_argdouble", "i64 @lumen_ffi_argdouble(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argdouble(i64 {av})");
                        let d = self.vreg();
                        let _ = writeln!(out, "  {d} = bitcast i64 {raw} to double");
                        ("double".into(), d)
                    }
                    Type::Named(n) if matches!(n.as_str(), "i8" | "u8" | "bool") => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = trunc i64 {raw} to i8");
                        ("i8".into(), x)
                    }
                    Type::Named(n) if matches!(n.as_str(), "i16" | "u16") => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = trunc i64 {raw} to i16");
                        ("i16".into(), x)
                    }
                    Type::Named(n) if matches!(n.as_str(), "i32" | "u32") => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                        let x = self.vreg();
                        let _ = writeln!(out, "  {x} = trunc i64 {raw} to i32");
                        ("i32".into(), x)
                    }
                    Type::Ptr(_) => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                        let ptr_r = self.vreg();
                        let _ = writeln!(out, "  {ptr_r} = inttoptr i64 {raw} to ptr");
                        ("ptr".into(), ptr_r)
                    }
                    Type::Named(n) if matches!(n.as_str(), "ptr" | "str") => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                        let ptr_r = self.vreg();
                        let _ = writeln!(out, "  {ptr_r} = inttoptr i64 {raw} to ptr");
                        ("ptr".into(), ptr_r)
                    }
                    Type::Named(n) if self.cabi.get(n).is_some() => {
                        let st = self.cabi.get(n).unwrap();
                        let sz = st.size;
                        let pty = placer.structure(st, &self.cabi);
                        self.need("lumen_ffi_struct_arg", "void @lumen_ffi_struct_arg(i64, ptr, i64, ptr)");
                        // A Lumen struct value is packed field by field; a cbuf
                        // or pointer is copied.
                        let desc = self.struct_desc(n).unwrap_or_else(|| "null".to_string());
                        let tmp = self.vreg();
                        let arr_sz = sz.max(16);
                        let _ = writeln!(out, "  {tmp} = alloca [{arr_sz} x i8], align 8");
                        if !pty.starts_with("ptr") {
                            let _ = writeln!(out, "  store {{ i64, i64 }} zeroinitializer, ptr {tmp}, align 8");
                        }
                        let _ = writeln!(
                            out,
                            "  call void @lumen_ffi_struct_arg(i64 {av}, ptr {tmp}, i64 {sz}, ptr {desc})"
                        );
                        if pty.starts_with("ptr") {
                            (pty, tmp)
                        } else {
                            let loaded = self.vreg();
                            let _ = writeln!(out, "  {loaded} = load {pty}, ptr {tmp}, align 8");
                            (pty, loaded)
                        }
                    }
                    _ => {
                        self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                        let raw = self.vreg();
                        let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                        ("i64".into(), raw)
                    }
                }
            } else if self.known_float(a, ctx) {
                self.need("lumen_ffi_argdouble", "i64 @lumen_ffi_argdouble(i64)");
                let raw = self.vreg();
                let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argdouble(i64 {av})");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = bitcast i64 {raw} to double");
                ("double".into(), d)
            } else if matches!(a, Expr::Str(_) | Expr::FStr(_)) {
                self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                let raw = self.vreg();
                let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                let ptr_r = self.vreg();
                let _ = writeln!(out, "  {ptr_r} = inttoptr i64 {raw} to ptr");
                ("ptr".into(), ptr_r)
            } else {
                self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                let raw = self.vreg();
                let _ = writeln!(out, "  {raw} = call i64 @lumen_ffi_argint(i64 {av})");
                ("i64".into(), raw)
            };
            let by_value = matches!(ef.params.get(i).map(|p| &p.ty), Some(Type::Named(n)) if self.cabi.get(n).is_some());
            if !by_value {
                placer.scalar(&llty);
            }
            let extension = ef
                .params
                .get(i)
                .map_or("", |p| crate::struct_abi::type_extension(&self.target_triple, &p.ty));
            call_args.push(format!("{llty}{extension} {reg}"));
            param_lltys.push(llty);
        }

        let fixed_count = ef.params.len() + usize::from(sret_reg.is_some());
        let ret_llty: String = if sret_reg.is_some() {
            "void".into()
        } else if let Some(ty) = ret_struct_ty {
            ty
        } else {
            match &ef.ret {
                Type::Nil => "void",
                Type::Named(n) if matches!(n.as_str(), "f16" | "bf16") => "i16",
                Type::Named(n) if n == "f32" => "float",
                Type::Named(n) if n == "f64" => "double",
                Type::Named(n) if matches!(n.as_str(), "i8" | "u8" | "bool") => "i8",
                Type::Named(n) if matches!(n.as_str(), "i16" | "u16") => "i16",
                Type::Named(n) if matches!(n.as_str(), "i32" | "u32") => "i32",
                Type::Ptr(_) => "ptr",
                Type::Named(n) if n == "ptr" => "ptr",
                _ => "i64",
            }
            .into()
        };

        let decl_sig = if ef.is_variadic {
            let fixed_slice = &param_lltys[..fixed_count.min(param_lltys.len())];
            if fixed_slice.is_empty() {
                "...".to_string()
            } else {
                format!("{}, ...", fixed_slice.join(", "))
            }
        } else {
            param_lltys.join(", ")
        };
        self.need(&ef.name, &format!("{ret_llty} @{}({decl_sig})", ef.name));

        let args_str = call_args.join(", ");
        let call_head = if ef.is_variadic {
            format!("{ret_llty} ({decl_sig})")
        } else {
            ret_llty.clone()
        };

        if let Some((sr, sz)) = sret_reg {
            self.need("lumen_cbuf_new_copy", "i64 @lumen_cbuf_new_copy(ptr, i64)");
            let _ = writeln!(out, "  call {call_head} @{}({args_str})", ef.name);
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_cbuf_new_copy(ptr {sr}, i64 {sz})");
            return Ok(r);
        }

        if ret_llty == "void" {
            let _ = writeln!(out, "  call void @{}({args_str})", ef.name);
            self.need("lumen_nil", "i64 @lumen_nil()");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_nil()");
            return Ok(r);
        }

        let raw_ret = self.vreg();
        let _ = writeln!(out, "  {raw_ret} = call {call_head} @{}({args_str})", ef.name);
        if let Some(sz) = ret_struct_sz {
            self.need("lumen_cbuf_new_copy", "i64 @lumen_cbuf_new_copy(ptr, i64)");
            let tmp = self.vreg();
            let _ = writeln!(out, "  {tmp} = alloca [{} x i64], align 8", sz.div_ceil(8).max(1));
            let _ = writeln!(out, "  store {ret_llty} {raw_ret}, ptr {tmp}, align 8");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i64 @lumen_cbuf_new_copy(ptr {tmp}, i64 {sz})");
            return Ok(r);
        }
        if let Some(nullable) = crate::cabi::extern_str_return(&ef.ret) {
            self.need("lumen_ffi_retstr", "i64 @lumen_ffi_retstr(i64, ptr, i64)");
            let lib = self.extern_libs.get(&ef.name).map_or("", String::as_str);
            let who = self.dyn_str(&format!("{lib}!{}", ef.name));
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = call i64 @lumen_ffi_retstr(i64 {raw_ret}, ptr {who}, i64 {})",
                i64::from(nullable)
            );
            return Ok(r);
        }
        let r = self.vreg();
        match &ef.ret {
            Type::Named(n) if n == "f16" => {
                self.need("lumen_raw_f16_to_f32", "float @lumen_raw_f16_to_f32(i16)");
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let f = self.vreg();
                let d = self.vreg();
                let _ = writeln!(out, "  {f} = call float @lumen_raw_f16_to_f32(i16 {raw_ret})");
                let _ = writeln!(out, "  {d} = fpext float {f} to double");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {d})");
            }
            Type::Named(n) if n == "bf16" => {
                self.need("lumen_raw_bf16_to_f32", "float @lumen_raw_bf16_to_f32(i16)");
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let f = self.vreg();
                let d = self.vreg();
                let _ = writeln!(out, "  {f} = call float @lumen_raw_bf16_to_f32(i16 {raw_ret})");
                let _ = writeln!(out, "  {d} = fpext float {f} to double");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {d})");
            }
            Type::Named(n) if n == "f32" => {
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let d = self.vreg();
                let _ = writeln!(out, "  {d} = fpext float {raw_ret} to double");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {d})");
            }
            Type::Named(n) if n == "f64" => {
                self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_double(double {raw_ret})");
            }
            Type::Named(n) if matches!(n.as_str(), "i8" | "i16" | "i32") => {
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let ext = self.vreg();
                let _ = writeln!(out, "  {ext} = sext {ret_llty} {raw_ret} to i64");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {ext})");
            }
            Type::Named(n) if matches!(n.as_str(), "u8" | "u16" | "u32") => {
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let ext = self.vreg();
                let _ = writeln!(out, "  {ext} = zext {ret_llty} {raw_ret} to i64");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {ext})");
            }
            Type::Named(n) if n == "bool" => {
                self.need("lumen_bool", "i64 @lumen_bool(i32)");
                let c = self.vreg();
                let _ = writeln!(out, "  {c} = icmp ne i8 {raw_ret}, 0");
                let z = self.vreg();
                let _ = writeln!(out, "  {z} = zext i1 {c} to i32");
                let _ = writeln!(out, "  {r} = call i64 @lumen_bool(i32 {z})");
            }
            Type::Ptr(_) => {
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let pi = self.vreg();
                let _ = writeln!(out, "  {pi} = ptrtoint ptr {raw_ret} to i64");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
            }
            Type::Named(n) if n == "ptr" => {
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let pi = self.vreg();
                let _ = writeln!(out, "  {pi} = ptrtoint ptr {raw_ret} to i64");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {pi})");
            }
            _ => {
                self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                let _ = writeln!(out, "  {r} = call i64 @lumen_from_int(i64 {raw_ret})");
            }
        }
        Ok(r)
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
        "zip" => ("lumen_list_zip", 1),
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
        "strip" | "trim" => ("lumen_str_trim", 0),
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
        "ends_with" => ("lumen_str_ends_with", 1),
        "repeat" => ("lumen_str_repeat", 1),
        "join" => ("lumen_join", 1),
        _ => return None,
    };
    (nargs == want).then_some((sym, nargs + 1))
}

// Encode a Rust string into an LLVM c"..." byte literal (with trailing NUL).
// Returns (encoded, total_byte_count_including_nul).
fn encode_cstr(s: &str) -> (String, usize) {
    let mut out = String::new();
    let mut n = 0usize;
    for b in s.bytes() {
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
        BinOp::Ne => "one",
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
        assert!(ir.contains("define internal fastcc i64 @lmraw_fib"), "{ir}");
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
