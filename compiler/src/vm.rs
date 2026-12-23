//! Register-based bytecode VM for Lumen.
//!
//! Compiles a `Program` (already processed by `desugar` and `lift`) into flat
//! register-based bytecode chunks and executes them reusing `Interp`'s `Value`,
//! `LumenMap`, `wrap48`, and builtin dispatch tables for exact conformance.
use crate::ast::*;
use crate::interp::order;
use crate::interp::{
    check_range_size, lumen_map, num_of, values_eq, Interp, LumenMap, Value,
};
use std::cell::RefCell;
use std::collections::HashMap;

/// Multiply-rotate hasher (the Fx scheme) for the VM's caches, whose keys
/// are addresses and small ids. SipHash's DoS resistance buys nothing there,
/// and it cost a measurable share of every method call.
#[derive(Default, Clone, Copy)]
pub(crate) struct FxHasher(u64);
impl FxHasher {
    #[inline]
    fn add(&mut self, x: u64) {
        self.0 = (self.0.rotate_left(5) ^ x).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}
impl std::hash::Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut w = [0u8; 8];
            w[..chunk.len()].copy_from_slice(chunk);
            self.add(u64::from_le_bytes(w));
        }
    }
    #[inline]
    fn write_u32(&mut self, x: u32) {
        self.add(x as u64);
    }
    #[inline]
    fn write_usize(&mut self, x: usize) {
        self.add(x as u64);
    }
}
pub(crate) type FxMap<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<FxHasher>>;
use crate::lstr::LStr;
use std::rc::Rc;

mod statements;
mod expressions;
mod execute;
mod methods;

type VmStructMeta = (Rc<str>, Rc<[Rc<str>]>, bool);

const VM_CALL_DEPTH_LIMIT: usize = 1000;
/// Register slots in a VM's frame stack (PERF-25). A call whose frame does
/// not fit in what is left falls back to a heap register file.
const VM_STACK_SLOTS: usize = 1 << 15;

/// One contiguous register stack for a VM's frames. Slots below `sp` hold
/// live frames; slots at and above `sp` are uninitialized and never read.
/// The buffers are allocated on the first call and never grow, so slices
/// handed to running frames stay valid while deeper calls push frames.
struct FrameStack {
    regs: Vec<Value>,
    init: Vec<bool>,
    regs_ptr: *mut Value,
    init_ptr: *mut bool,
    sp: usize,
}

impl FrameStack {
    fn new() -> Self {
        Self {
            regs: Vec::new(),
            init: Vec::new(),
            regs_ptr: std::ptr::null_mut(),
            init_ptr: std::ptr::null_mut(),
            sp: 0,
        }
    }

    /// Base of a new frame of `n` slots, or None when it does not fit.
    #[inline]
    fn fits(&mut self, n: usize) -> bool {
        if self.regs_ptr.is_null() {
            // Both vectors keep length 0: their elements are managed here,
            // so dropping the vectors frees the buffers and nothing else.
            self.regs = Vec::with_capacity(VM_STACK_SLOTS);
            self.init = Vec::with_capacity(VM_STACK_SLOTS);
            self.regs_ptr = self.regs.as_mut_ptr();
            self.init_ptr = self.init.as_mut_ptr();
        }
        self.sp + n <= VM_STACK_SLOTS
    }
}

#[derive(Clone, Debug)]
enum Op {
    Move { dst: u16, src: u16 },
    LoadConst { dst: u16, idx: u32 },
    LoadInt { dst: u16, val: i64 },
    LoadBool { dst: u16, val: bool },
    LoadNil { dst: u16 },
    LoadLocal { dst: u16, slot: u16, name: u32 },
    StoreLocal { slot: u16, src: u16 },
    LoadName { dst: u16, global: Option<u32>, fn_id: Option<u32>, name: u32 },
    StoreGlobal { global: u32, src: u16 },

    Neg { dst: u16, src: u16 },
    Not { dst: u16, src: u16 },
    BitNot { dst: u16, src: u16 },
    // Boxed: `Type` is 56 bytes and would make every op 64 bytes.
    Cast { dst: u16, src: u16, ty: Box<Type> },
    /// The type and refusal of a number parameter of a `@nogc` function.
    CheckParameter { src: u16, check: Box<(Type, String)> },

    BinOp { dst: u16, op: BinOp, lhs: u16, rhs: u16 },
    /// `lhs op imm` with an integer literal on the right: one dispatch
    /// instead of LoadInt + BinOp. Same results as BinOp with Int(imm).
    BinOpImm { dst: u16, op: BinOp, lhs: u16, imm: i64 },
    /// Comparison fused with the branch of an `if`, `elif` or `while`:
    /// jumps when `lhs op rhs` is false. Same results and errors as
    /// BinOp followed by JumpIfFalse.
    JumpIfNotCmp { op: BinOp, lhs: u16, rhs: u16, target: usize },
    JumpIfNotCmpImm { op: BinOp, lhs: u16, imm: i64, target: usize },
    IsTruthy { dst: u16, src: u16 },

    Jump(usize),
    JumpIfFalse { cond: u16, target: usize },
    JumpIfTrue { cond: u16, target: usize },
    JumpIfNotNil { src: u16, target: usize },

    ForRangeInit {
        var_reg: u16,
        cur_reg: u16,
        limit_reg: u16,
        lo_reg: u16,
        hi_reg: u16,
        jump_end: usize,
    },
    ForRangeStep {
        var_reg: u16,
        cur_reg: u16,
        limit_reg: u16,
        jump_body: usize,
    },
    ForRangeStepInit {
        var_reg: u16,
        cur_reg: u16,
        limit_reg: u16,
        step_reg: u16,
        lo_reg: u16,
        hi_reg: u16,
        s_reg: u16,
        jump_end: usize,
    },
    ForRangeStepNext {
        var_reg: u16,
        cur_reg: u16,
        limit_reg: u16,
        step_reg: u16,
        jump_body: usize,
    },
    IterInit {
        iter_reg: u16,
        vec_reg: u16,
        idx_reg: u16,
    },
    IterNext {
        vec_reg: u16,
        idx_reg: u16,
        var_reg: u16,
        jump_end: usize,
    },

    BuildList { dst: u16, start: u16, len: u16 },
    ListPush { list_reg: u16, val_reg: u16 },
    BuildMap { dst: u16, start: u16, pairs: u16 },
    BuildRange { dst: u16, lo: u16, hi: u16 },
    FormatStr { dst: u16, parts: Box<[FPartCompiled]> },

    GetIndex { dst: u16, obj: u16, idx: u16 },
    SetIndex { obj: u16, idx: u16, val: u16 },
    Slice { dst: u16, obj: u16, lo: Option<u16>, hi: Option<u16> },

    GetField { dst: u16, obj: u16, field: u32 },
    SetField { obj: u16, field: u32, val: u16 },
    // Typed C access (`*p`, `p.field`, `p[i]` on a `*T` or repr(C) value):
    // `base` holds the pointer, `idx` the dynamic index terms in order.
    /// Whether a by-value C variable holds C memory rather than a Lumen value.
    IsCMemory { dst: u16, src: u16 },
    CLoad { dst: u16, base: u16, idx: Box<[u16]>, acc: Box<crate::cabi::ResolvedCAccess> },
    CStore { src: u16, base: u16, idx: Box<[u16]>, acc: Box<crate::cabi::ResolvedCAccess> },
    // `local.field` read and write straight from a local slot, without
    // copying the struct reference into a scratch register first.
    GetFieldLocal { dst: u16, slot: u16, name: u32, field: u32 },
    SetFieldLocal { slot: u16, name: u32, field: u32, val: u16 },

    CallDirect { dst: u16, fn_id: u32, arg_start: u16, argc: u16 },
    CallExtern { dst: u16, extern_id: u32, arg_start: u16, argc: u16 },
    TailCallDirect { fn_id: u32, arg_start: u16, argc: u16 },
    CallValue { dst: u16, callee: u16, arg_start: u16, argc: u16 },
    CallBuiltin { dst: u16, name: u32, arg_start: u16, argc: u16 },
    CallNamedStruct { dst: u16, struct_id: u32, fields: Box<[(u32, u16)]> },
    NewStructPositional { dst: u16, struct_id: u32, arg_start: u16, argc: u16 },
    MakeClosure { dst: u16, fn_id: u32, cap_start: u16, cap_count: u16 },

    CallModuleOrMethod {
        dst: u16,
        obj: Option<u16>,
        module_name: u32,
        global_slot: Option<u32>,
        local_slot: Option<u16>,
        method: u32,
        arg_start: u16,
        argc: u16,
        may_be_module: bool,
    },

    /// `cleanup` marks the catch of a lowered `defer`, which ends in Reraise.
    PushHandler { catch_reg: u16, catch_pc: usize, cleanup: bool },
    PopHandler,
    Raise(u16),
    /// Raise the error that this frame's cleanup handler caught in the
    /// register, with the line and frames it had there.
    Reraise(u16),
    Return(u16),
}

// Ops are copied and matched in the dispatch loop: keep them small. A large
// payload belongs behind a Box.
const _: () = assert!(std::mem::size_of::<Op>() <= 32);

#[derive(Clone, Debug)]
enum FPartCompiled {
    Lit(String),
    Reg(u16),
}

#[derive(Clone, Debug)]
struct Chunk {
    ops: Vec<Op>,
    /// `(first op index, source line)`, sorted by op index. Errors look up
    /// the faulting op here, so tracking lines costs nothing while running.
    lines: Vec<(u32, u32)>,
    num_regs: usize,
    param_count: usize,
    // Shared so the call stack kept for error traces costs a refcount bump.
    name: Rc<str>,
}

#[derive(Clone, Copy)]
struct LoopCtx {
    continue_pc: Option<usize>,
    try_depth: usize,
}

#[derive(Clone)]
struct CompiledProgram {
    consts: Vec<Value>,
    names: Vec<String>,
    fn_defs: Vec<Rc<FnDef>>,
    externs: Vec<VmExtern>,
    cabi: crate::cabi::CLayout,
    fn_ids: HashMap<String, u32>,
    chunks: Vec<Rc<Chunk>>,
    structs: Vec<Rc<StructDef>>,
    // struct name -> method name -> function id; nested so lookups borrow.
    methods: HashMap<String, HashMap<String, u32>>,
    global_ids: HashMap<String, u32>,
    // Narrow `static` names and the machine type their stores wrap to.
    static_narrow: Vec<(String, &'static str)>,
    top_chunk: Rc<Chunk>,
    call_main: bool,
}

#[derive(Clone)]
struct VmExtern {
    library: String,
    abi: String,
    function: ExternFn,
}

impl CompiledProgram {
    fn defines(&self, mname: &str) -> bool {
        self.methods.values().any(|m| m.contains_key(mname))
    }

    fn method_id(&self, sname: &str, mname: &str) -> Option<u32> {
        self.methods.get(sname)?.get(mname).copied()
    }
}

impl CompiledProgram {
    fn intern_name(names: &mut Vec<String>, map: &mut HashMap<String, u32>, s: &str) -> u32 {
        if let Some(&id) = map.get(s) {
            return id;
        }
        let id = names.len() as u32;
        names.push(s.to_string());
        map.insert(s.to_string(), id);
        id
    }

    fn intern_global(global_ids: &mut HashMap<String, u32>, s: &str) -> u32 {
        if let Some(&id) = global_ids.get(s) {
            return id;
        }
        let id = global_ids.len() as u32;
        global_ids.insert(s.to_string(), id);
        id
    }
}

struct SharedTables<'a> {
    consts: &'a mut Vec<Value>,
    names: &'a mut Vec<String>,
    name_map: &'a mut HashMap<String, u32>,
    global_ids: &'a mut HashMap<String, u32>,
    fn_ids: &'a HashMap<String, u32>,
    struct_ids: &'a HashMap<String, u32>,
    extern_ids: &'a HashMap<String, u32>,
    cabi: &'a crate::cabi::CLayout,
}

struct FnCompiler<'a> {
    shared: SharedTables<'a>,
    ops: Vec<Op>,
    lines: Vec<(u32, u32)>,
    is_top_level: bool,
    self_tail_fn: Option<(u32, usize)>,
    locals: HashMap<String, u16>,
    next_reg: u16,
    max_regs: u16,
    loop_stack: Vec<LoopCtx>,
    /// Local slots certainly assigned at the current point of compilation:
    /// parameters, then locals after their `let` or assignment in this block
    /// or an enclosing one. Arithmetic reads these registers in place instead
    /// of copying them through `LoadLocal` (which checks the init flag).
    def_init: std::collections::HashSet<u16>,
    break_patches: Vec<usize>,
    continue_patches: Vec<(usize, usize)>, // (op_idx, loop_depth)
    try_depth: usize,
    /// Declared types of variables in scope, for typed C access. Follows the
    /// interpreter's lexical rules (`Interp::cur_types`): a typed `let` or a
    /// `let` of a cast sets the type, an untyped `let` clears it, a nested
    /// block drops what it changed, and a function starts from its typed
    /// parameters.
    cur_types: HashMap<String, Type>,
}

impl<'a> FnCompiler<'a> {
    fn new(
        shared: SharedTables<'a>,
        is_top_level: bool,
        params: &[Param],
        self_tail_fn: Option<(u32, usize)>,
    ) -> Self {
        let mut locals = HashMap::new();
        let mut next_reg = 0u16;
        let cur_types = params
            .iter()
            .filter(|p| !matches!(p.ty, Type::Unknown))
            .map(|p| (p.name.clone(), p.ty.clone()))
            .collect();
        if !is_top_level {
            for p in params {
                locals.insert(p.name.clone(), next_reg);
                next_reg += 1;
            }
        }
        Self {
            shared,
            ops: Vec::new(),
            lines: Vec::new(),
            is_top_level,
            self_tail_fn,
            locals,
            next_reg,
            max_regs: next_reg,
            loop_stack: Vec::new(),
            def_init: (0..next_reg).collect(),
            break_patches: Vec::new(),
            continue_patches: Vec::new(),
            try_depth: 0,
            cur_types,
        }
    }

    /// Compile a nested block. Assignments inside it may not run (a branch,
    /// a loop that runs zero times, a `try` body cut short), so the set of
    /// certainly-assigned locals is restored afterwards. `bound` is a loop
    /// variable, assigned before each pass through the body.
    /// The line of the statement that is being compiled, 0 if unknown.
    fn last_line(&self) -> u32 {
        self.lines.last().map_or(0, |&(_, line)| line)
    }

    fn compile_block(&mut self, body: &[Stmt], bound: Option<u16>) -> Result<(), String> {
        let saved = self.def_init.clone();
        let saved_types = self.cur_types.clone();
        if let Some(b) = bound {
            self.def_init.insert(b);
        }
        let res = body.iter().try_for_each(|s| self.compile_stmt(s));
        self.def_init = saved;
        self.cur_types.retain(|k, v| saved_types.get(k) == Some(&*v));
        res
    }

    /// The typed C access `e` describes, if it is rooted at a variable with a
    /// declared C pointer or repr(C) type.
    fn c_access(&self, e: &Expr) -> Result<Option<crate::cabi::ResolvedCAccess>, String> {
        crate::cabi::resolve_access(e, self.shared.cabi, &self.cur_types)
    }

    /// Registers for a typed access's base pointer and dynamic index terms.
    fn c_access_operands(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
    ) -> Result<(u16, Box<[u16]>), String> {
        let base = self.compile_expr(&acc.base)?;
        let mut idx = Vec::with_capacity(acc.dyn_terms.len());
        for (e, _) in &acc.dyn_terms {
            idx.push(self.compile_expr(e)?);
        }
        Ok((base, idx.into_boxed_slice()))
    }

    /// Test what the by-value C variable `root` holds. Returns the jump that is
    /// taken when it holds an ordinary Lumen value.
    fn emit_c_memory_test(&mut self, acc: &crate::cabi::ResolvedCAccess) -> Result<usize, String> {
        let src = self.compile_expr(&acc.base)?;
        let dst = self.alloc_reg();
        self.emit(Op::IsCMemory { dst, src });
        Ok(self.emit(Op::JumpIfFalse { cond: dst, target: 0 }))
    }

    /// Compile with the variable `root` treated as unannotated.
    fn without_c_type<T>(
        &mut self,
        root: &str,
        compile: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        let ty = self.cur_types.remove(root);
        let res = compile(self);
        if let Some(ty) = ty {
            self.cur_types.insert(root.to_string(), ty);
        }
        res
    }

    fn patch_jump(&mut self, at: usize) {
        let here = self.current_pc();
        if let Op::Jump(t) = &mut self.ops[at] {
            *t = here;
        }
    }

    /// `target = value` where `target` is the C access `acc`.
    fn compile_c_assign(
        &mut self,
        acc: crate::cabi::ResolvedCAccess,
        target: &Expr,
        value: &Expr,
    ) -> Result<(), String> {
        let Some(root) = acc.by_value_root().map(str::to_string) else {
            return self.compile_c_store(acc, value);
        };
        let saved_top = self.next_reg;
        let ordinary = self.emit_c_memory_test(&acc)?;
        self.compile_c_store(acc, value)?;
        let end = self.emit(Op::Jump(0));
        let here = self.current_pc();
        self.patch_false_jump(ordinary, here);
        self.without_c_type(&root, |c| c.compile_assign(target, value))?;
        self.patch_jump(end);
        self.next_reg = saved_top;
        Ok(())
    }

    fn compile_c_store(&mut self, acc: crate::cabi::ResolvedCAccess, value: &Expr) -> Result<(), String> {
        let saved_top = self.next_reg;
        let src = self.compile_expr(value)?;
        let (base, idx) = self.c_access_operands(&acc)?;
        self.emit(Op::CStore { src, base, idx, acc: Box::new(acc) });
        self.next_reg = saved_top;
        Ok(())
    }

    /// Register holding operand `e`: a certainly-assigned local's own slot,
    /// else a fresh register with the value compiled into it.
    fn operand(&mut self, e: &Expr) -> Result<u16, String> {
        if let Expr::Ident(n) = e {
            if !self.is_top_level {
                if let Some(&slot) = self.locals.get(n) {
                    if self.def_init.contains(&slot) {
                        return Ok(slot);
                    }
                }
            }
        }
        self.compile_expr(e)
    }

    fn alloc_reg(&mut self) -> u16 {
        let r = self.next_reg;
        self.next_reg = self.next_reg.saturating_add(1);
        if self.next_reg > self.max_regs {
            self.max_regs = self.next_reg;
        }
        r
    }

    fn bind_local(&mut self, name: &str) -> u16 {
        if let Some(&r) = self.locals.get(name) {
            r
        } else {
            let r = self.alloc_reg();
            self.locals.insert(name.to_string(), r);
            r
        }
    }

    fn intern_name(&mut self, s: &str) -> u32 {
        CompiledProgram::intern_name(self.shared.names, self.shared.name_map, s)
    }

    fn intern_global(&mut self, s: &str) -> u32 {
        CompiledProgram::intern_global(self.shared.global_ids, s)
    }

    fn add_const(&mut self, v: Value) -> u32 {
        let idx = self.shared.consts.len() as u32;
        self.shared.consts.push(v);
        idx
    }

    fn emit(&mut self, op: Op) -> usize {
        let idx = self.ops.len();
        self.ops.push(op);
        idx
    }

    /// Emit a jump taken when `cond` is false and return its index for
    /// `patch_false_jump`. A comparison condition becomes one fused
    /// instruction; anything else is compiled and tested by JumpIfFalse.
    fn emit_false_jump(&mut self, cond: &Expr) -> Result<usize, String> {
        if let Expr::Binary { op, lhs, rhs } = cond {
            if is_cmp_op(*op) {
                Self::check_expr_supported(cond)?;
                // Operand order and in-place reads as in compile_expr's
                // generic binary arm.
                let l = if writes_no_locals(rhs) {
                    self.operand(lhs)?
                } else {
                    self.compile_expr(lhs)?
                };
                if let Expr::Int(n) = &**rhs {
                    return Ok(self.emit(Op::JumpIfNotCmpImm { op: *op, lhs: l, imm: *n, target: 0 }));
                }
                let r = self.operand(rhs)?;
                return Ok(self.emit(Op::JumpIfNotCmp { op: *op, lhs: l, rhs: r, target: 0 }));
            }
        }
        let cr = self.compile_expr(cond)?;
        Ok(self.emit(Op::JumpIfFalse { cond: cr, target: 0 }))
    }

    fn patch_false_jump(&mut self, idx: usize, to: usize) {
        match &mut self.ops[idx] {
            Op::JumpIfFalse { target, .. }
            | Op::JumpIfNotCmp { target, .. }
            | Op::JumpIfNotCmpImm { target, .. } => *target = to,
            _ => unreachable!("patch_false_jump on a non-jump"),
        }
    }

    /// Put the value of `expr`, just compiled into scratch register `r`,
    /// into `dst`. When `expr` ends in one instruction that unconditionally
    /// writes `r` (no branch can skip it), that instruction writes `dst`
    /// instead and no `Move` is emitted.
    fn move_result(&mut self, expr: &Expr, r: u16, dst: u16) {
        let straight = match expr {
            Expr::Ident(_) | Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil => true,
            Expr::Field { .. } | Expr::Call { .. } | Expr::Method { .. } => true,
            Expr::Binary { op, .. } => !matches!(op, BinOp::And | BinOp::Or | BinOp::Coalesce),
            _ => false,
        };
        if straight && r != dst {
            if let Some(last) = self.ops.last_mut() {
                let slot = match last {
                    Op::LoadConst { dst: d, .. }
                    | Op::LoadInt { dst: d, .. }
                    | Op::LoadBool { dst: d, .. }
                    | Op::LoadLocal { dst: d, .. }
                    | Op::LoadName { dst: d, .. }
                    | Op::BinOp { dst: d, .. }
                    | Op::BinOpImm { dst: d, .. }
                    | Op::GetField { dst: d, .. }
                    | Op::GetFieldLocal { dst: d, .. }
                    | Op::CallDirect { dst: d, .. }
                    | Op::CallExtern { dst: d, .. }
                    | Op::CallValue { dst: d, .. }
                    | Op::CallBuiltin { dst: d, .. }
                    | Op::NewStructPositional { dst: d, .. }
                    | Op::CallModuleOrMethod { dst: d, .. } => Some(d),
                    _ => None,
                };
                if let Some(d) = slot {
                    if *d == r {
                        *d = dst;
                        return;
                    }
                }
            }
        }
        self.emit(Op::Move { dst, src: r });
    }

    /// Store `expr`'s result (in scratch register `r`) into local `slot`:
    /// retarget the final instruction as `move_result` does, else emit
    /// `StoreLocal`. Every retargetable instruction marks its destination
    /// initialised, as `StoreLocal` does.
    fn store_result(&mut self, expr: &Expr, r: u16, slot: u16) {
        let before = self.ops.len();
        self.move_result(expr, r, slot);
        if self.ops.len() > before {
            // move_result emitted a Move: use StoreLocal instead.
            self.ops.pop();
            self.emit(Op::StoreLocal { slot, src: r });
        }
    }

    fn current_pc(&self) -> usize {
        self.ops.len()
    }

    fn check_expr_supported(e: &Expr) -> Result<(), String> {
        match e {
            Expr::AddrOf(_) => Err(needs_build("the address of a variable")),
            Expr::Zeroed => Err(needs_build("`zeroed()`")),
            Expr::Utf16Str(_) => Err(needs_build("a UTF-16 string")),
            Expr::InlineAsm { .. } => Err(needs_build("inline assembly")),
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => Ok(()),
            Expr::Lambda { .. } => Err("unsupported in vm: unlifted lambda".into()),
            Expr::TypeApp { .. } => {
                Err("unsupported in vm: unmonomorphized type application".into())
            }
            _ => Ok(()),
        }
    }

    /// Local slot and interned name when `expr` is `self` or a local
    /// variable, as compile_expr would load with LoadLocal.
    fn local_slot_of(&mut self, expr: &Expr) -> Option<(u16, u32)> {
        if self.is_top_level {
            return None;
        }
        let n = match expr {
            Expr::SelfExpr => "self",
            Expr::Ident(n) => n.as_str(),
            _ => return None,
        };
        let slot = *self.locals.get(n)?;
        Some((slot, self.intern_name(n)))
    }

    fn finish(self, param_count: usize, name: String) -> Chunk {
        Chunk {
            ops: self.ops,
            lines: self.lines,
            num_regs: (self.max_regs as usize).max(param_count).max(1),
            param_count,
            name: Rc::from(name),
        }
    }
}

/// The VM's inline operator cases: ints and floats of the same kind.
/// Anything else goes to `numeric_binop`, then `Vm::binop_generic`.
#[inline(always)]
fn fast_binop(op: BinOp, lv: &Value, rv: &Value) -> Option<Value> {
    let fast = match (op, lv, rv) {
                        (BinOp::Add, Value::Int(a), Value::Int(b)) => {
                            Some(Value::Int(a.wrapping_add(*b)))
                        }
                        (BinOp::Sub, Value::Int(a), Value::Int(b)) => {
                            Some(Value::Int(a.wrapping_sub(*b)))
                        }
                        (BinOp::Mul, Value::Int(a), Value::Int(b)) => {
                            Some(Value::Int(a.wrapping_mul(*b)))
                        }
                        (BinOp::Eq, Value::Int(a), Value::Int(b)) => Some(Value::Bool(a == b)),
                        (BinOp::Ne, Value::Int(a), Value::Int(b)) => Some(Value::Bool(a != b)),
                        (BinOp::Lt, Value::Int(a), Value::Int(b)) => Some(Value::Bool(a < b)),
                        (BinOp::Le, Value::Int(a), Value::Int(b)) => Some(Value::Bool(a <= b)),
                        (BinOp::Gt, Value::Int(a), Value::Int(b)) => Some(Value::Bool(a > b)),
                        (BinOp::Ge, Value::Int(a), Value::Int(b)) => Some(Value::Bool(a >= b)),
                        (BinOp::Add, Value::Float(a), Value::Float(b)) => Some(Value::Float(a + b)),
                        (BinOp::Sub, Value::Float(a), Value::Float(b)) => Some(Value::Float(a - b)),
                        (BinOp::Mul, Value::Float(a), Value::Float(b)) => Some(Value::Float(a * b)),
                        (BinOp::Lt, Value::Float(a), Value::Float(b)) => Some(Value::Bool(a < b)),
                        (BinOp::Le, Value::Float(a), Value::Float(b)) => Some(Value::Bool(a <= b)),
                        (BinOp::Gt, Value::Float(a), Value::Float(b)) => Some(Value::Bool(a > b)),
                        (BinOp::Ge, Value::Float(a), Value::Float(b)) => Some(Value::Bool(a >= b)),
                        _ => None,
    };
    match fast {
        Some(v) => Some(v),
        None => numeric_binop(op, lv, rv),
    }
}

/// Operators with an int-int case in `fast_binop`, so `x op <int literal>`
/// compiles to BinOpImm.
fn has_int_fast_path(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
    )
}

fn is_cmp_op(op: BinOp) -> bool {
    matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
}

/// `a op b` for two ints, as `fast_binop` computes it; `op` satisfies
/// `has_int_fast_path`.
#[inline(always)]
fn int_binop_imm(op: BinOp, a: i64, b: i64) -> Value {
    match op {
        BinOp::Add => Value::Int(a.wrapping_add(b)),
        BinOp::Sub => Value::Int(a.wrapping_sub(b)),
        BinOp::Mul => Value::Int(a.wrapping_mul(b)),
        _ => Value::Bool(int_cmp(op, a, b)),
    }
}

/// `a op b` for two ints; `op` satisfies `is_cmp_op` (or is Add/Sub/Mul,
/// which `int_binop_imm` handles before calling this).
#[inline(always)]
fn int_cmp(op: BinOp, a: i64, b: i64) -> bool {
    match op {
        BinOp::Eq => a == b,
        BinOp::Ne => a != b,
        BinOp::Lt => a < b,
        BinOp::Le => a <= b,
        BinOp::Gt => a > b,
        BinOp::Ge => a >= b,
        _ => unreachable!("int_cmp on {op:?}"),
    }
}

/// True when evaluating `e` cannot assign a local variable of the
/// enclosing function. Conservative: only plain value expressions qualify.
/// Number operators the VM's inline fast path leaves out, with Interp::binop's
/// results. None: the generic path decides (including zero divisors, which
/// raise there).
#[inline(never)]
fn numeric_binop(op: BinOp, l: &Value, r: &Value) -> Option<Value> {
    match (op, l, r) {
        (BinOp::Div, Value::Int(a), Value::Int(b)) if *b != 0 => Some(Value::Int(a.wrapping_div(*b))),
        (BinOp::Mod, Value::Int(a), Value::Int(b)) if *b != 0 => Some(Value::Int(a.wrapping_rem(*b))),
        (BinOp::BitAnd, Value::Int(a), Value::Int(b)) => Some(Value::Int(a & b)),
        (BinOp::BitOr, Value::Int(a), Value::Int(b)) => Some(Value::Int(a | b)),
        (BinOp::BitXor, Value::Int(a), Value::Int(b)) => Some(Value::Int(a ^ b)),
        // Interp::binop converts a mixed pair to floats first.
        (op, Value::Float(a), Value::Float(b)) => float_fast(op, *a, *b),
        (op, Value::Int(a), Value::Float(b)) => float_fast(op, *a as f64, *b),
        (op, Value::Float(a), Value::Int(b)) => float_fast(op, *a, *b as f64),
        _ => None,
    }
}

/// Float arithmetic and comparison with Interp::binop's results (Rust `%`
/// on f64 is C `fmod`, like the native runtime). None: not handled here.
#[inline]
fn float_fast(op: BinOp, a: f64, b: f64) -> Option<Value> {
    Some(match op {
        BinOp::Add => Value::Float(a + b),
        BinOp::Sub => Value::Float(a - b),
        BinOp::Mul => Value::Float(a * b),
        BinOp::Div => Value::Float(a / b),
        BinOp::Mod => Value::Float(a % b),
        BinOp::Lt => Value::Bool(a < b),
        BinOp::Le => Value::Bool(a <= b),
        BinOp::Gt => Value::Bool(a > b),
        BinOp::Ge => Value::Bool(a >= b),
        BinOp::Eq => Value::Bool(a == b),
        BinOp::Ne => Value::Bool(a != b),
        _ => return None,
    })
}

fn writes_no_locals(e: &Expr) -> bool {
    match e {
        Expr::Ident(_)
        | Expr::Int(_)
        | Expr::Float(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::SelfExpr => true,
        Expr::Field { obj, .. } => writes_no_locals(obj),
        Expr::Index { obj, index } => writes_no_locals(obj) && writes_no_locals(index),
        Expr::Binary { lhs, rhs, .. } => writes_no_locals(lhs) && writes_no_locals(rhs),
        Expr::Unary { expr, .. } => writes_no_locals(expr),
        Expr::Call { callee, args } => writes_no_locals(callee) && args.iter().all(writes_no_locals),
        Expr::Method { obj, args, .. } => writes_no_locals(obj) && args.iter().all(writes_no_locals),
        _ => false,
    }
}

/// Compile every function. After an error, `failed_line` is the line of the
/// statement it is about, or 0.
/// The error for code that neither `lumen run` engine can run.
fn needs_build(what: &str) -> String {
    format!("unsupported in vm: {what} needs a native program, use `lumen build`")
}

fn compile_program(prog: &Program, failed_line: &mut u32) -> Result<CompiledProgram, String> {
    let cabi = crate::cabi::CLayout::from_program(prog)?;

    let mut consts = Vec::new();
    let mut names = Vec::new();
    let mut name_map = HashMap::new();
    let mut fn_defs: Vec<Rc<FnDef>> = Vec::new();
    let mut fn_ids: HashMap<String, u32> = HashMap::new();
    let mut externs: Vec<VmExtern> = Vec::new();
    let mut extern_ids: HashMap<String, u32> = HashMap::new();
    let mut struct_list: Vec<StructDef> = Vec::new();
    let mut struct_ids: HashMap<String, u32> = HashMap::new();
    let mut method_defs: Vec<((String, String), Rc<FnDef>)> = Vec::new();
    let mut top_stmts: Vec<Stmt> = Vec::new();
    let mut static_inits: Vec<Stmt> = Vec::new();
    let mut static_narrow: Vec<(String, &'static str)> = Vec::new();

    for item in prog {
        match item {
            Item::Fn(f) => {
                let id = fn_defs.len() as u32;
                fn_ids.insert(f.name.clone(), id);
                fn_defs.push(Rc::new(f.clone()));
            }
            Item::Struct(s) => {
                let idx = if let Some(&sid) = struct_ids.get(&s.name) {
                    sid as usize
                } else {
                    let sid = struct_list.len() as u32;
                    struct_ids.insert(s.name.clone(), sid);
                    struct_list.push(StructDef {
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
                    sid as usize
                };
                if !s.fields.is_empty() {
                    struct_list[idx].fields = s.fields.clone();
                }
                for m in &s.methods {
                    method_defs.push(((s.name.clone(), m.name.clone()), Rc::new(m.clone())));
                }
            }
            Item::ExternBlock(block) => {
                for function in &block.fns {
                    let id = externs.len() as u32;
                    extern_ids.insert(function.name.clone(), id);
                    externs.push(VmExtern {
                        library: block.lib.clone(),
                        abi: block.abi.clone(),
                        function: function.clone(),
                    });
                }
            }
            // A `static` is a VM global that functions read and assign by
            // name; it is set before the other top-level statements run.
            Item::Static { name, value, ty, .. } => {
                if let Some(t) = crate::interp::static_narrow_type(ty) {
                    static_narrow.push((name.clone(), t));
                }
                static_inits.push(Stmt::Assign {
                    target: Expr::Ident(name.clone()),
                    value: value.clone(),
                })
            }
            Item::Import(_)
            | Item::Const { .. }
            | Item::Trait(_)
            | Item::Enum(_)
            | Item::TypeAlias { .. } => {}
            Item::Stmt(s) => top_stmts.push(s.clone()),
        }
    }

    if !static_inits.is_empty() {
        static_inits.append(&mut top_stmts);
        top_stmts = static_inits;
    }
    let mut methods: HashMap<String, HashMap<String, u32>> = HashMap::new();
    let method_count = method_defs.len();
    for ((sname, mname), mdef) in method_defs {
        let id = fn_defs.len() as u32;
        fn_defs.push(mdef);
        methods.entry(sname).or_default().insert(mname, id);
    }

    let mut global_ids: HashMap<String, u32> = HashMap::new();
    let fn_count = fn_defs.len();
    // Methods were appended after every free function.
    let method_start = fn_count - method_count;

    let mut chunks = Vec::with_capacity(fn_count);
    for (idx, fdef) in fn_defs.iter().enumerate() {
        let is_method = idx >= method_start;
        let tail_id = if is_method {
            None
        } else {
            Some((idx as u32, fdef.params.len()))
        };
        let mut fc = FnCompiler::new(
            SharedTables {
                consts: &mut consts,
                names: &mut names,
                name_map: &mut name_map,
                global_ids: &mut global_ids,
                fn_ids: &fn_ids,
                struct_ids: &struct_ids,
                extern_ids: &extern_ids,
                cabi: &cabi,
            },
            false,
            &fdef.params,
            tail_id,
        );
        if fdef.has_attr("nogc") {
            for (i, p) in fdef.params.iter().enumerate() {
                if let Some(what) = crate::casts::parameter_refusal(&fdef.name, i, p) {
                    fc.emit(Op::CheckParameter { src: i as u16, check: Box::new((p.ty.clone(), what)) });
                }
            }
        }
        for s in &fdef.body {
            if let Err(e) = fc.compile_stmt(s) {
                // A file may hold code for native builds only, such as a GPU
                // kernel, as long as the program does not use it here.
                if is_method || !e.starts_with("unsupported in vm:") || crate::refs::program_reaches(prog, &fdef.name) {
                    *failed_line = fc.last_line().max(fdef.start_line());
                    return Err(e);
                }
                break;
            }
        }
        let nil_r = fc.alloc_reg();
        fc.emit(Op::LoadNil { dst: nil_r });
        fc.emit(Op::Return(nil_r));
        chunks.push(Rc::new(fc.finish(fdef.params.len(), fdef.name.clone())));
    }

    let mut top_fc = FnCompiler::new(
        SharedTables {
            consts: &mut consts,
            names: &mut names,
            name_map: &mut name_map,
            global_ids: &mut global_ids,
            fn_ids: &fn_ids,
            struct_ids: &struct_ids,
            extern_ids: &extern_ids,
            cabi: &cabi,
        },
        true,
        &[],
        None,
    );
    for s in &top_stmts {
        if let Err(e) = top_fc.compile_stmt(s) {
            *failed_line = top_fc.last_line();
            return Err(e);
        }
    }
    let nil_r = top_fc.alloc_reg();
    top_fc.emit(Op::LoadNil { dst: nil_r });
    top_fc.emit(Op::Return(nil_r));
    let top_chunk = Rc::new(top_fc.finish(0, "<top>".into()));

    let structs = struct_list.into_iter().map(Rc::new).collect();
    let call_main = !crate::refs::program_references_main(prog) && fn_ids.contains_key("main");

    Ok(CompiledProgram {
        consts,
        names,
        fn_defs,
        externs,
        cabi,
        fn_ids,
        chunks,
        structs,
        methods,
        global_ids,
        static_narrow,
        top_chunk,
        call_main,
    })
}

/// The field name and position a field access found last. Every value of one
/// struct type shares its name strings, so comparing the pointer is enough
/// to know that the position still holds; keeping the `Rc` keeps the address
/// from being reused by another name.
type FieldHint = Option<(Rc<str>, u32)>;

/// Position of the field `name` (name id `id`) in `fields`.
#[inline(always)]
fn find_field(
    hints: &mut Vec<FieldHint>,
    id: u32,
    fields: &[(Rc<str>, Value)],
    name: &str,
) -> Option<usize> {
    if let Some(Some((key, at))) = hints.get(id as usize) {
        if fields.get(*at as usize).is_some_and(|(k, _)| Rc::ptr_eq(k, key)) {
            return Some(*at as usize);
        }
    }
    find_field_slow(hints, id, fields, name)
}

#[inline(never)]
fn find_field_slow(
    hints: &mut Vec<FieldHint>,
    id: u32,
    fields: &[(Rc<str>, Value)],
    name: &str,
) -> Option<usize> {
    let at = fields.iter().position(|(k, _)| &**k == name)?;
    if hints.len() <= id as usize {
        hints.resize(id as usize + 1, None);
    }
    hints[id as usize] = Some((fields[at].0.clone(), at as u32));
    Some(at)
}

pub struct Vm {
    prog: Rc<CompiledProgram>,
    globals: Rc<RefCell<Vec<Option<Value>>>>,
    // Per global id: the machine type a narrow `static` wraps stores to.
    global_narrow: Vec<Option<&'static str>>,
    call_depth: usize,
    current_line: u32,
    helper_interp: Interp,
    // Per struct id: the shared type name and field-name strings, so a
    // construction clones reference counts instead of allocating strings.
    /// Name, field names, and whether values may join a cycle
    /// (`crate::cycles::struct_may_hold_containers`).
    struct_meta: Vec<VmStructMeta>,
    // Spare register-initialised flag vectors, reused across calls so a call
    // does not allocate one.
    init_pool: Vec<Vec<bool>>,
    // Register files returned by finished calls, reused by the next calls.
    reg_pool: Vec<Vec<Value>>,
    // Per name id: where `find_field` last found that field.
    field_hints: Vec<FieldHint>,
    // Per name id: the struct type that method was last called on, and the
    // function it names there. `method_cache` holds every pair seen.
    method_hints: Vec<Option<(Rc<str>, Option<u32>)>>,
    closure_ids: FxMap<usize, (Rc<str>, usize)>,
    // Struct method lookups by (struct-name allocation, method name id).
    // The cached Rc keeps that allocation alive, so its address cannot be
    // reused by another name while the entry exists.
    method_cache: FxMap<(usize, u32), (Rc<str>, Option<u32>)>,
    /// Builtin module functions by (module name id, function name id), for
    /// calls such as `math.sqrt(x)` that no local or global shadows.
    module_fn_cache: FxMap<(u32, u32), Option<&'static crate::builtins::ModuleFn>>,
    // Names of active functions, outermost first, and the line and frames
    // captured when an error was first raised. A caught error clears them.
    call_stack: Vec<Rc<str>>,
    error_line: u32,
    error_trace: Vec<String>,
    raised: crate::lstr::Raised,
    frames: FrameStack,
}

/// Immutable callback factory state. Callback calls receive a newly created
/// VM, so no mutable reference aliases the suspended program VM. Globals are
/// shared through a short-lived `RefCell` borrow at each load/store.
#[cfg(any(windows, unix))]
struct CallbackVmContext {
    prog: Rc<CompiledProgram>,
    globals: Rc<RefCell<Vec<Option<Value>>>>,
    global_narrow: Vec<Option<&'static str>>,
    struct_meta: Vec<VmStructMeta>,
}

#[cfg(any(windows, unix))]
impl CallbackVmContext {
    fn from_vm(vm: &Vm) -> Self {
        Self {
            prog: Rc::clone(&vm.prog),
            globals: Rc::clone(&vm.globals),
            global_narrow: vm.global_narrow.clone(),
            struct_meta: vm.struct_meta.clone(),
        }
    }

    fn make_vm(&self) -> Vm {
        Vm {
            prog: Rc::clone(&self.prog),
            globals: Rc::clone(&self.globals),
            global_narrow: self.global_narrow.clone(),
            call_depth: 0,
            current_line: 0,
            helper_interp: Interp::new(),
            struct_meta: self.struct_meta.clone(),
            init_pool: Vec::new(),
            reg_pool: Vec::new(),
            field_hints: Vec::new(),
            method_hints: Vec::new(),
            closure_ids: FxMap::default(),
            method_cache: FxMap::default(),
            module_fn_cache: FxMap::default(),
            call_stack: Vec::new(),
            error_line: 0,
            error_trace: Vec::new(),
            raised: Default::default(),
            frames: FrameStack::new(),
        }
    }
}

/// Address for a `CLoad`/`CStore`: the base register plus the index terms.
fn c_op_addr(
    regs: &[Value],
    base: u16,
    idx: &[u16],
    acc: &crate::cabi::ResolvedCAccess,
) -> Result<usize, String> {
    let mut buf = [0i64; 4];
    let mut heap = Vec::new();
    let vals: &mut [i64] = if idx.len() <= buf.len() { &mut buf[..idx.len()] } else {
        heap.resize(idx.len(), 0);
        &mut heap
    };
    for (slot, r) in vals.iter_mut().zip(idx) {
        *slot = match &regs[*r as usize] {
            Value::Int(n) => *n,
            _ => return Err("pointer/array index must be int".into()),
        };
    }
    crate::cabi::access_addr(&regs[base as usize], acc, vals)
}

pub fn run(prog: &Program) -> Result<(), String> {
    run_with_diagnostics(prog).0
}

/// Run a program and also return, for an uncaught runtime error, the source
/// line where it was raised and the active functions, innermost first, in the
/// same form the tree-walking interpreter reports them.
pub fn run_with_diagnostics(prog: &Program) -> (Result<(), String>, u32, Vec<String>) {
    let mut failed_line = 0;
    let compiled = match compile_program(prog, &mut failed_line) {
        Ok(c) => c,
        Err(e) => return (Err(e), failed_line, Vec::new()),
    };
    // LUMEN_VM_DUMP=1 prints each function's bytecode to stderr before the
    // program runs (for investigating VM code generation and performance).
    if std::env::var_os("LUMEN_VM_DUMP").is_some_and(|v| v != "0") {
        for c in compiled.chunks.iter().chain(std::iter::once(&compiled.top_chunk)) {
            eprintln!("== {} (params {}, regs {})", c.name, c.param_count, c.num_regs);
            for (i, op) in c.ops.iter().enumerate() {
                eprintln!("  {i:4} {op:?}");
            }
        }
    }
    let num_globals = compiled.global_ids.len();
    let helper_interp = Interp::new();
    let struct_meta = compiled
        .structs
        .iter()
        .map(|sd| {
            (
                helper_interp.rc_name(&sd.name),
                helper_interp.field_names(sd),
                crate::cycles::struct_may_hold_containers(sd),
            )
        })
        .collect();
    let mut global_narrow: Vec<Option<&'static str>> = vec![None; num_globals];
    for (name, ty) in &compiled.static_narrow {
        if let Some(&g) = compiled.global_ids.get(name) {
            if let Some(slot) = global_narrow.get_mut(g as usize) {
                *slot = Some(ty);
            }
        }
    }
    let mut vm = Vm {
        prog: Rc::new(compiled),
        globals: Rc::new(RefCell::new(vec![None; num_globals])),
        global_narrow,
        call_depth: 0,
        current_line: 0,
        helper_interp,
        struct_meta,
        init_pool: Vec::new(),
        reg_pool: Vec::new(),
        field_hints: Vec::new(),
        method_hints: Vec::new(),
        closure_ids: FxMap::default(),
        method_cache: FxMap::default(),
        module_fn_cache: FxMap::default(),
        call_stack: Vec::new(),
        error_line: 0,
        error_trace: Vec::new(),
        raised: Default::default(),
        frames: FrameStack::new(),
    };
    let r = vm.execute_program();
    if r.is_err() && vm.error_line == 0 {
        vm.error_line = vm.current_line;
    }
    (r, vm.error_line, std::mem::take(&mut vm.error_trace))
}

/// An error whose `defer` or `errdefer` cleanup is running.
struct CaughtError {
    /// The value in the catch register; its identity finds the entry.
    msg: Rc<LStr>,
    line: u32,
    trace: Vec<String>,
}

impl Chunk {
    /// Source line of op `pc`: the last table entry at or before it.
    fn line_at(&self, pc: usize) -> Option<u32> {
        let i = self.lines.partition_point(|&(p, _)| p as usize <= pc);
        (i > 0).then(|| self.lines[i - 1].1)
    }
}

impl Vm {
    pub fn current_line(&self) -> u32 {
        self.current_line
    }

    fn execute_program(&mut self) -> Result<(), String> {
        #[cfg(any(windows, unix))]
        let _engine_guard = crate::ffi_callbacks::enter_engine();
        // A callback must not reborrow this VM while its execution is suspended
        // inside native code. Keep an immutable factory context separate from
        // the active VM; each callback gets a fresh VM with shared globals.
        #[cfg(any(windows, unix))]
        let callback_context = CallbackVmContext::from_vm(self);
        #[cfg(any(windows, unix))]
        let _cb_guard = crate::ffi::enter_interp_cb_scope(
            &callback_context as *const CallbackVmContext as *mut (),
            Self::native_callback,
        );
        let top = self.prog.top_chunk.clone();
        self.exec_chunk(&top, Vec::new(), None)?;
        if self.prog.call_main {
            let main_id = self.prog.fn_ids["main"] as usize;
            let chunk = self.prog.chunks[main_id].clone();
            self.call_chunk(&chunk, Vec::new(), None)?;
        }
        Ok(())
    }

    /// Run a Lumen function in a separate VM when native code calls a callback
    /// pointer while this VM is suspended (see `execute_program`).
    #[cfg(any(windows, unix))]
    fn native_callback(ctx: *mut (), fn_val: &Value, args: &[Value]) -> Result<Value, String> {
        // SAFETY: `ctx` points to the immutable factory local in
        // `execute_program`. Native calls and callbacks are synchronous, so it
        // remains alive until the scope guard is dropped. It is not the active
        // VM, and this runner never creates a mutable reference to it.
        let context = unsafe { &*(ctx as *const CallbackVmContext) };
        let mut vm = context.make_vm();
        let Value::Func(def, caps) = fn_val else {
            return Err("callback: value is not a function".into());
        };
        vm.call_func_slice(def, caps, args)
    }

    #[inline]
    fn call_chunk(
        &mut self,
        chunk: &Chunk,
        args: Vec<Value>,
        tail_fn_id: Option<usize>,
    ) -> Result<Value, String> {
        self.call_framed(chunk, |vm| vm.exec_chunk(chunk, args, tail_fn_id))
    }

    /// Calls `fn_id` with the arguments `a` followed by `b`, cloned straight
    /// into a frame on the register stack (PERF-25). A frame that does not
    /// fit takes the heap register file path instead.
    #[inline]
    fn call_fn_parts(&mut self, fn_id: usize, a: &[Value], b: &[Value]) -> Result<Value, String> {
        let chunk = self.prog.chunks[fn_id].clone();
        let nargs = a.len() + b.len();
        if nargs != chunk.param_count {
            return Err(format!(
                "{}: arity mismatch: expected {}, got {}",
                crate::imports::source_name(&chunk.name), chunk.param_count, nargs
            ));
        }
        let n = chunk.num_regs.max(nargs);
        if !self.frames.fits(n) {
            let mut args = self.take_regs(n);
            args.extend_from_slice(a);
            args.extend_from_slice(b);
            return self.call_chunk(&chunk, args, Some(fn_id));
        }
        self.call_framed(&chunk, |vm| vm.exec_on_stack(&chunk, a, b, n, Some(fn_id)))
    }

    #[inline(always)]
    fn exec_on_stack(
        &mut self,
        chunk: &Chunk,
        a: &[Value],
        b: &[Value],
        n: usize,
        tail_fn_id: Option<usize>,
    ) -> Result<Value, String> {
        let base = self.frames.sp;
        self.frames.sp = base + n;
        let nargs = a.len() + b.len();
        // SAFETY: `fits` checked that base..base + n lies inside both
        // buffers, which never move. Slots at and above the old `sp` belong
        // to no live frame, and `a` and `b` are caller registers below `base`
        // or other storage, so the new frame aliases nothing. Every slot is
        // written before the slices are formed, and dropped before `sp` is
        // lowered again, so no value is read uninitialized or leaked.
        unsafe {
            let p = self.frames.regs_ptr.add(base);
            for (i, v) in a.iter().chain(b).enumerate() {
                std::ptr::write(p.add(i), v.clone());
            }
            for i in nargs..n {
                std::ptr::write(p.add(i), Value::Nil);
            }
            let ip = self.frames.init_ptr.add(base);
            std::ptr::write_bytes(ip, 1, nargs);
            std::ptr::write_bytes(ip.add(nargs), 0, n - nargs);
            let regs = std::slice::from_raw_parts_mut(p, n);
            let init = std::slice::from_raw_parts_mut(ip, n);
            let r = self.exec_chunk_body(chunk, regs, init, tail_fn_id);
            for i in 0..n {
                // Scalars own nothing; skip the out-of-line drop call.
                if !(*p.add(i)).is_scalar() {
                    std::ptr::drop_in_place(p.add(i));
                }
            }
            self.frames.sp = base;
            r
        }
    }

    #[inline(always)]
    fn call_framed(
        &mut self,
        chunk: &Chunk,
        run: impl FnOnce(&mut Self) -> Result<Value, String>,
    ) -> Result<Value, String> {
        if self.call_depth >= VM_CALL_DEPTH_LIMIT {
            return Err(format!(
                "recursion depth exceeded {} (in '{}')",
                VM_CALL_DEPTH_LIMIT, chunk.name
            ));
        }
        crate::cycles::safepoint();
        self.call_depth += 1;
        self.call_stack.push(chunk.name.clone());
        let res = run(self);
        if res.is_err() && self.error_trace.is_empty() {
            self.error_line = self.current_line;
            self.error_trace = self.call_stack.iter().rev().map(|n| crate::srcmap::display_fn_name(n)).collect();
        }
        self.call_stack.pop();
        self.call_depth -= 1;
        res
    }

    fn call_fn_id(&mut self, fn_id: usize, args: Vec<Value>) -> Result<Value, String> {
        let chunk = self.prog.chunks[fn_id].clone();
        if args.len() != chunk.param_count {
            return Err(format!(
                "{}: arity mismatch: expected {}, got {}",
                crate::imports::source_name(&chunk.name),
                chunk.param_count,
                args.len()
            ));
        }
        self.call_chunk(&chunk, args, Some(fn_id))
    }

    fn call_func_value(
        &mut self,
        def: &FnDef,
        captured: &[Value],
        args: Vec<Value>,
    ) -> Result<Value, String> {
        self.call_func_slice(def, captured, &args)
    }

    /// Function id for a closure's definition, cached by the definition's
    /// address. The cached name is compared, so a reused address can only
    /// map to the id that name lookup would also return.
    fn closure_fn_id(&mut self, def: &FnDef) -> Result<usize, String> {
        let key = def as *const FnDef as usize;
        if let Some((name, id)) = self.closure_ids.get(&key) {
            if **name == *def.name {
                return Ok(*id);
            }
        }
        let id = *self
            .prog
            .fn_ids
            .get(&def.name)
            .ok_or_else(|| format!("undefined function: {}", crate::imports::source_name(&def.name)))? as usize;
        self.closure_ids.insert(key, (Rc::from(def.name.as_str()), id));
        Ok(id)
    }

    fn call_func_slice(
        &mut self,
        def: &FnDef,
        captured: &[Value],
        args: &[Value],
    ) -> Result<Value, String> {
        let expected = def.params.len().saturating_sub(captured.len());
        if args.len() != expected {
            return Err(format!(
                "{}: arity mismatch: expected {}, got {}",
                crate::imports::source_name(&def.name),
                expected,
                args.len()
            ));
        }
        let fn_id = self.closure_fn_id(def)?;
        self.call_fn_parts(fn_id, captured, args)
    }

    /// An empty argument vector with room for `cap` values, taken from the
    /// pool of finished register files when one is available.
    #[inline]
    fn take_regs(&mut self, cap: usize) -> Vec<Value> {
        match self.reg_pool.pop() {
            Some(mut v) => {
                v.reserve(cap);
                v
            }
            None => Vec::with_capacity(cap),
        }
    }

    /// The operator cases `fast_binop` leaves: dunder methods, `in` on a
    /// map, then the interpreter's binop, which owns every other rule.
    fn binop_generic(&mut self, op: BinOp, lv: &Value, rv: &Value) -> Result<Value, String> {
        let lv = lv.clone();
        let rv = rv.clone();
        if let Some(res) = self.try_binary_dunder(op, &lv, &rv) {
            return res;
        }
        if matches!(op, BinOp::In | BinOp::NotIn) {
            if let Value::Map(ref m) = rv {
                let has = self.map_has(m, &lv)?;
                return Ok(Value::Bool(if op == BinOp::In { has } else { !has }));
            }
        }
        self.helper_interp.binop(op, lv, rv)
    }

    fn value_truthy(&mut self, v: &Value) -> Result<bool, String> {
        match v {
            Value::Bool(b) => Ok(*b),
            Value::Nil => Ok(false),
            Value::Struct { .. } => {
                if let Some(res) = self.try_dunder(v.clone(), "__bool__", Vec::new()) {
                    match res? {
                        Value::Bool(b) => Ok(b),
                        _ => Err("__bool__ must return bool".into()),
                    }
                } else {
                    Err("condition must be a bool (Lumen has strict truthiness)".into())
                }
            }
            _ => Err("condition must be a bool (Lumen has strict truthiness)".into()),
        }
    }

    fn validate_map_key_hash(&mut self, k: &Value) -> Result<(), String> {
        if matches!(k, Value::Struct { .. }) {
            if let Some(res) = self.try_dunder(k.clone(), "__hash__", Vec::new()) {
                if !matches!(res?, Value::Int(_)) {
                    return Err("__hash__ must return int".into());
                }
            }
        }
        Ok(())
    }

    fn map_keys_eq(&mut self, a: &Value, b: &Value) -> Result<bool, String> {
        if matches!(a, Value::Struct { .. }) {
            if let Some(res) = self.try_dunder(a.clone(), "__eq__", vec![b.clone()]) {
                let rv = res?;
                return self.value_truthy(&rv);
            }
        }
        Ok(values_eq(a, b))
    }

    fn map_find_slot(&mut self, m: &Rc<RefCell<LumenMap>>, key: &Value) -> Result<Option<usize>, String> {
        self.validate_map_key_hash(key)?;
        if !matches!(key, Value::Struct { .. }) {
            return Ok(m.borrow().pos(key));
        }
        let cands = m.borrow().struct_keys();
        for (slot, k) in cands {
            if self.map_keys_eq(&k, key)? {
                return Ok(Some(slot));
            }
        }
        Ok(None)
    }

    fn map_get(&mut self, m: &Rc<RefCell<LumenMap>>, key: &Value) -> Result<Option<Value>, String> {
        Ok(match self.map_find_slot(m, key)? {
            Some(slot) => m.borrow().get_slot(slot),
            None => None,
        })
    }

    fn map_has(&mut self, m: &Rc<RefCell<LumenMap>>, key: &Value) -> Result<bool, String> {
        Ok(self.map_find_slot(m, key)?.is_some())
    }

    fn map_set(&mut self, m: &Rc<RefCell<LumenMap>>, key: Value, val: Value) -> Result<(), String> {
        if !matches!(key, Value::Struct { .. }) {
            m.borrow_mut().set(key, val);
            return Ok(());
        }
        let slot = self.map_find_slot(m, &key)?;
        m.borrow_mut().set_slot_or_push(slot, key, val);
        Ok(())
    }

    fn map_remove(&mut self, m: &Rc<RefCell<LumenMap>>, key: &Value) -> Result<Option<Value>, String> {
        if !matches!(key, Value::Struct { .. }) {
            return Ok(m.borrow_mut().remove(key));
        }
        Ok(match self.map_find_slot(m, key)? {
            Some(slot) => m.borrow_mut().remove_slot(slot),
            None => None,
        })
    }

    fn format_val(&mut self, v: &Value, top: bool, depth: u32) -> Result<LStr, String> {
        if depth >= Value::REPR_DEPTH_LIMIT {
            return Ok("...".into());
        }
        match v {
            Value::Str(s) => {
                if top {
                    Ok(s.as_ref().clone())
                } else {
                    Ok(s.quoted())
                }
            }
            Value::List(items) => {
                let snap = items.borrow().clone();
                let mut parts = Vec::with_capacity(snap.len());
                for item in &snap {
                    parts.push(self.format_val(item, false, depth + 1)?);
                }
                Ok(LStr::listing("[", &parts, "]"))
            }
            Value::Map(entries) => {
                let snap: Vec<(Value, Value)> = entries
                    .borrow()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                let mut parts = Vec::with_capacity(snap.len());
                for (k, val) in &snap {
                    let ks = self.format_val(k, false, depth + 1)?;
                    let vs = self.format_val(val, false, depth + 1)?;
                    parts.push(LStr::entry(ks, &vs));
                }
                Ok(LStr::listing("{", &parts, "}"))
            }
            Value::Struct { name, fields } => {
                if !top {
                    if let Some(res) = self.try_dunder(v.clone(), "__repr__", Vec::new()) {
                        return match res? {
                            Value::Str(s) => Ok(s.as_ref().clone()),
                            _ => Err("__repr__ must return str".into()),
                        };
                    }
                }
                if let Some(res) = self.try_dunder(v.clone(), "__str__", Vec::new()) {
                    return match res? {
                        Value::Str(s) => Ok(s.as_ref().clone()),
                        _ => Err("__str__ must return str".into()),
                    };
                }
                let snap = fields.borrow().clone();
                let mut parts = Vec::with_capacity(snap.len());
                for (k, val) in &snap {
                    let vs = self.format_val(val, false, depth + 1)?;
                    parts.push(LStr::entry(k.as_bytes(), &vs));
                }
                Ok(LStr::listing(&format!("{}(", crate::imports::source_name(name)), &parts, ")"))
            }
            other => Ok(other.to_string().into()),
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_vm(src: &str) -> Result<(), String> {
        let prog = crate::compile(src, std::path::Path::new("."), false)
            .map_err(|e| format!("{e:?}"))?;
        run(&prog)
    }

    #[test]
    fn comparisons_in_branches_and_int_literal_operands_fuse() {
        let src = concat!(
            "fn fib(n: int) -> int:\n",
            "    if n < 2:\n",
            "        return n\n",
            "    return fib(n - 1) + fib(n - 2)\n",
            "fn main():\n",
            "    let i = 0\n",
            "    let k = 10\n",
            "    while i < k:\n",
            "        i = i + 1 + fib(i)\n",
            "    print(i)\n",
        );
        let prog = crate::compile(src, std::path::Path::new("."), false).expect("compile");
        let cp = compile_program(&prog, &mut 0).expect("vm compile");
        let fib = cp.chunks.iter().find(|c| &*c.name == "fib").expect("fib chunk");
        let main = cp.chunks.iter().find(|c| &*c.name == "main").expect("main chunk");
        let count = |c: &Chunk, f: fn(&Op) -> bool| c.ops.iter().filter(|o| f(o)).count();
        assert_eq!(count(fib, |o| matches!(o, Op::JumpIfNotCmpImm { op: BinOp::Lt, imm: 2, .. })), 1);
        assert_eq!(count(fib, |o| matches!(o, Op::BinOpImm { op: BinOp::Sub, .. })), 2);
        assert_eq!(count(fib, |o| matches!(o, Op::LoadInt { .. } | Op::JumpIfFalse { .. })), 0);
        assert_eq!(count(main, |o| matches!(o, Op::JumpIfNotCmp { op: BinOp::Lt, .. })), 1);
        run_vm(src).expect("fused program runs");
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn callback_vm_context_is_separate_and_shares_global_store() {
        let ast = crate::compile("fn main():\n    pass\n", std::path::Path::new("."), false).unwrap();
        let compiled = compile_program(&ast, &mut 0).unwrap();
        let helper_interp = Interp::new();
        let struct_meta = compiled
            .structs
            .iter()
            .map(|sd| (
                helper_interp.rc_name(&sd.name),
                helper_interp.field_names(sd),
                crate::cycles::struct_may_hold_containers(sd),
            ))
            .collect();
        let vm = Vm {
            prog: Rc::new(compiled),
            globals: Rc::new(RefCell::new(Vec::new())),
            global_narrow: Vec::new(),
            call_depth: 0,
            current_line: 0,
            helper_interp,
            struct_meta,
            init_pool: Vec::new(),
            reg_pool: Vec::new(),
            field_hints: Vec::new(),
            method_hints: Vec::new(),
            closure_ids: FxMap::default(),
            method_cache: FxMap::default(),
            module_fn_cache: FxMap::default(),
            call_stack: Vec::new(),
            error_line: 0,
            error_trace: Vec::new(),
            raised: Default::default(),
            frames: FrameStack::new(),
        };
        let context = CallbackVmContext::from_vm(&vm);
        let callback_vm = context.make_vm();

        assert_ne!(&vm as *const Vm as usize, &context as *const CallbackVmContext as usize);
        assert_ne!(&vm as *const Vm as usize, &callback_vm as *const Vm as usize);
        assert!(Rc::ptr_eq(&vm.globals, &callback_vm.globals));
        vm.globals.borrow_mut().push(Some(Value::Int(17)));
        assert!(matches!(callback_vm.globals.borrow().first(), Some(Some(Value::Int(17)))));
    }

    #[test]
    fn vm_runs_fib_and_tail_recursion() {
        let src = r#"
fn fib(n):
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)

fn sum_tail(n, acc):
    if n == 0:
        return acc
    return sum_tail(n - 1, acc + n)

fn main():
    assert(fib(20) == 6765)
    assert(sum_tail(50000, 0) == 1250025000)
"#;
        run_vm(src).unwrap();
    }

    #[test]
    fn vm_runs_closures_structs_try_defer_coalesce_and_pipe() {
        let src = r#"
struct Counter:
    val: i64

impl Counter:
    fn add(self, n):
        self.val = self.val + n
        return self.val

fn make_adder(x):
    let k = x
    return fn(y): k + y

fn dbl(x):
    return x * 2

fn check_defer(xs):
    defer:
        xs.push(99)
    xs.push(1)
    return 0

fn main():
    let c = Counter(val: 10)
    if c.add(5) != 15:
        raise "c.add failed"
    if c.val != 15:
        raise "c.val failed"

    let add7 = make_adder(7)
    if add7(5) != 12:
        raise "closure failed"

    let caught = ""
    try:
        raise "boom"
    catch err:
        caught = err
    if caught != "boom":
        raise f"try/catch failed: {caught}"

    if (nil ?? 42) != 42:
        raise "coalesce failed"
    if (5 |> dbl) != 10:
        raise "pipe failed"

    let xs = []
    check_defer(xs)
    if xs.len() != 2 or xs[0] != 1 or xs[1] != 99:
        raise f"defer failed: {xs}"
"#;
        run_vm(src).unwrap();
    }

    #[test]
    fn vm_respects_builtin_module_shadowing_and_parallel_for() {
        let src = r#"
import mem

fn main():
    let fs = [10, 20, 30]
    assert(fs.len() == 3)

    let buf = mem.alloc(8 * 8)
    parallel for i in 0..8:
        mem.write_i64(mem.ptr_add(buf, i * 8), i * i)
    let sum = 0
    for i in 0..8:
        sum = sum + mem.read_i64(mem.ptr_add(buf, i * 8))
    mem.free(buf)
    assert(sum == 140)
"#;
        run_vm(src).unwrap();
    }
}
