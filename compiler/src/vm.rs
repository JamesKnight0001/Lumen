//! Register-based bytecode VM for Lumen.
//!
//! Compiles a `Program` (already processed by `desugar` and `lift`) into flat
//! register-based bytecode chunks and executes them reusing `Interp`'s `Value`,
//! `LumenMap`, `wrap48`, and builtin dispatch tables for exact conformance.
use crate::ast::*;
use crate::interp::{
    check_range_size, cmp_values, lumen_map, num_of, values_eq, Interp, LumenMap, Value,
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
use std::rc::Rc;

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
            Expr::AddrOf(_) => Err("unsupported in vm: address-of".into()),
            Expr::Zeroed => Err("unsupported in vm: zeroed literal".into()),
            Expr::Utf16Str(_) => Err("unsupported in vm: utf16 string literal".into()),
            Expr::InlineAsm { .. } => Err("unsupported in vm: inline assembly".into()),
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => Ok(()),
            Expr::Lambda { .. } => Err("unsupported in vm: unlifted lambda".into()),
            Expr::TypeApp { .. } => {
                Err("unsupported in vm: unmonomorphized type application".into())
            }
            _ => Ok(()),
        }
    }

    fn compile_let(&mut self, name: &str, value: &Expr) -> Result<(), String> {
        if self.is_top_level {
            let saved_top = self.next_reg;
            let r = self.compile_expr(value)?;
            let gid = self.intern_global(name);
            self.emit(Op::StoreGlobal { global: gid, src: r });
            self.next_reg = saved_top;
        } else {
            let slot = self.bind_local(name);
            let saved_top = self.next_reg;
            let r = self.compile_expr(value)?;
            self.store_result(value, r, slot);
            self.next_reg = saved_top;
            self.def_init.insert(slot);
        }
        Ok(())
    }

    fn compile_assign(&mut self, target: &Expr, value: &Expr) -> Result<(), String> {
        let saved_top = self.next_reg;
        match target {
            Expr::Ident(name) => {
                let r = self.compile_expr(value)?;
                if !self.is_top_level {
                    if let Some(&slot) = self.locals.get(name) {
                        self.store_result(value, r, slot);
                        self.next_reg = saved_top;
                        self.def_init.insert(slot);
                        return Ok(());
                    }
                }
                let gid = self.intern_global(name);
                self.emit(Op::StoreGlobal { global: gid, src: r });
                self.next_reg = saved_top;
                Ok(())
            }
            Expr::Field { obj, name } => {
                if let Some((slot, vname)) = self.local_slot_of(obj) {
                    let val_r = self.compile_expr(value)?;
                    let field = self.intern_name(name);
                    self.emit(Op::SetFieldLocal {
                        slot,
                        name: vname,
                        field,
                        val: val_r,
                    });
                    self.next_reg = saved_top;
                    return Ok(());
                }
                let obj_r = self.compile_expr(obj)?;
                let val_r = self.compile_expr(value)?;
                let field = self.intern_name(name);
                self.emit(Op::SetField {
                    obj: obj_r,
                    field,
                    val: val_r,
                });
                self.next_reg = saved_top;
                Ok(())
            }
            Expr::Index { obj, index } => {
                let later_pure = writes_no_locals(index) && writes_no_locals(value);
                let obj_r = if later_pure {
                    self.operand(obj)?
                } else {
                    self.compile_expr(obj)?
                };
                let idx_r = if writes_no_locals(value) {
                    self.operand(index)?
                } else {
                    self.compile_expr(index)?
                };
                let val_r = self.operand(value)?;
                self.emit(Op::SetIndex {
                    obj: obj_r,
                    idx: idx_r,
                    val: val_r,
                });
                self.next_reg = saved_top;
                Ok(())
            }
            Expr::Deref(_) => Err("unsupported in vm: pointer dereference write".into()),
            _ => Err("invalid assignment target".into()),
        }
    }

    fn compile_stmt(&mut self, stmt: &Stmt) -> Result<(), String> {
        match stmt {
            Stmt::SrcLine(line) => {
                let pc = self.ops.len() as u32;
                match self.lines.last_mut() {
                    Some(last) if last.0 == pc => last.1 = *line,
                    _ => self.lines.push((pc, *line)),
                }
                Ok(())
            }
            Stmt::Unsafe(stmts) => {
                // Not a scope: declarations inside `unsafe:`, including their
                // declared pointer types, stay visible after it, as in the
                // interpreter.
                stmts.iter().try_for_each(|s| self.compile_stmt(s))
            }
            Stmt::Defer(_) | Stmt::ErrDefer(_) | Stmt::Yield(_) => {
                Err("unsupported in vm: unlowered defer/yield".into())
            }
            Stmt::DerefAssign { ptr, value } => {
                let target = Expr::Deref(Box::new(ptr.clone()));
                match self.c_access(&target)? {
                    Some(acc) => self.compile_c_store(acc, value),
                    None => Err(
                        "dereference '*' requires a typed pointer (*T); use mem.write_* for untyped ptr"
                            .into(),
                    ),
                }
            }
            Stmt::Let { name, value, ty, .. } => {
                let res = self.compile_let(name, value);
                if !matches!(ty, Type::Unknown) {
                    self.cur_types.insert(name.clone(), ty.clone());
                } else if let Expr::Cast { ty: cast_ty, .. } = value {
                    self.cur_types.insert(name.clone(), cast_ty.clone());
                } else {
                    self.cur_types.remove(name);
                }
                res
            }
            Stmt::Assign { target, value }
                if matches!(target, Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_)) =>
            {
                match self.c_access(target)? {
                    Some(acc) => self.compile_c_assign(acc, target, value),
                    None => self.compile_assign(target, value),
                }
            }
            Stmt::Assign { target, value } => self.compile_assign(target, value),
            Stmt::ExprStmt(expr) => {
                let saved = self.next_reg;
                self.compile_expr(expr)?;
                self.next_reg = saved;
                Ok(())
            }
            Stmt::Return(None) => {
                let r = self.alloc_reg();
                self.emit(Op::LoadNil { dst: r });
                self.emit(Op::Return(r));
                Ok(())
            }
            Stmt::Return(Some(expr)) => {
                if let Some((self_id, self_arity)) = self.self_tail_fn {
                    if let Expr::Call { callee, args } = expr {
                        if let Expr::Ident(cname) = &**callee {
                            if self.shared.fn_ids.get(cname).copied() == Some(self_id)
                                && !self.locals.contains_key(cname)
                                && args.len() == self_arity
                            {
                                let argc = args.len() as u16;
                                let arg_start = self.next_reg;
                                self.next_reg = self.next_reg.saturating_add(argc);
                                if self.next_reg > self.max_regs {
                                    self.max_regs = self.next_reg;
                                }
                                for (i, a) in args.iter().enumerate() {
                                    let r = self.compile_expr(a)?;
                                    self.emit(Op::Move {
                                        dst: arg_start + i as u16,
                                        src: r,
                                    });
                                }
                                self.emit(Op::TailCallDirect {
                                    fn_id: self_id,
                                    arg_start,
                                    argc,
                                });
                                return Ok(());
                            }
                        }
                    }
                }
                let saved = self.next_reg;
                let r = self.compile_expr(expr)?;
                self.emit(Op::Return(r));
                self.next_reg = saved;
                Ok(())
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                let mut end_jumps = Vec::new();
                let saved = self.next_reg;
                let mut next_branch_jump = self.emit_false_jump(cond)?;
                self.next_reg = saved;
                self.compile_block(then, None)?;
                if !elifs.is_empty() || els.is_some() {
                    end_jumps.push(self.emit(Op::Jump(0)));
                }
                let next_target = self.current_pc();
                self.patch_false_jump(next_branch_jump, next_target);

                for (econd, ebody) in elifs {
                    let saved_e = self.next_reg;
                    next_branch_jump = self.emit_false_jump(econd)?;
                    self.next_reg = saved_e;
                    self.compile_block(ebody, None)?;
                    end_jumps.push(self.emit(Op::Jump(0)));
                    let after = self.current_pc();
                    self.patch_false_jump(next_branch_jump, after);
                }
                if let Some(ebody) = els {
                    self.compile_block(ebody, None)?;
                }
                let end_pc = self.current_pc();
                for j in end_jumps {
                    if let Op::Jump(t) = &mut self.ops[j] {
                        *t = end_pc;
                    }
                }
                Ok(())
            }
            Stmt::While { cond, body } => {
                let start_pc = self.current_pc();
                let saved = self.next_reg;
                let exit_jump = self.emit_false_jump(cond)?;
                self.next_reg = saved;

                let break_base = self.break_patches.len();
                let cont_base = self.continue_patches.len();
                self.loop_stack.push(LoopCtx {
                    continue_pc: Some(start_pc),
                    try_depth: self.try_depth,
                });
                self.compile_block(body, None)?;
                self.loop_stack.pop();
                self.emit(Op::Jump(start_pc));
                let end_pc = self.current_pc();
                self.patch_false_jump(exit_jump, end_pc);
                for j in self.break_patches.drain(break_base..) {
                    if let Op::Jump(t) = &mut self.ops[j] {
                        *t = end_pc;
                    }
                }
                for (j, _) in self.continue_patches.drain(cont_base..) {
                    if let Op::Jump(t) = &mut self.ops[j] {
                        *t = start_pc;
                    }
                }
                Ok(())
            }
            Stmt::For { var, iter, body } => {
                self.cur_types.remove(var);
                if self.is_top_level {
                    // Top-level for-loop mutates global `var` so functions or later stmts see it.
                    return self.compile_for_top_or_local(var, iter, body, true);
                }
                self.compile_for_top_or_local(var, iter, body, false)
            }
            Stmt::Break => {
                let ctx = *self
                    .loop_stack
                    .last()
                    .ok_or_else(|| "break outside loop".to_string())?;
                for _ in 0..(self.try_depth - ctx.try_depth) {
                    self.emit(Op::PopHandler);
                }
                let j = self.emit(Op::Jump(0));
                self.break_patches.push(j);
                Ok(())
            }
            Stmt::Continue => {
                let ctx = *self
                    .loop_stack
                    .last()
                    .ok_or_else(|| "continue outside loop".to_string())?;
                for _ in 0..(self.try_depth - ctx.try_depth) {
                    self.emit(Op::PopHandler);
                }
                let depth_idx = self.loop_stack.len() - 1;
                let target = ctx.continue_pc.unwrap_or(0);
                let j = self.emit(Op::Jump(target));
                if ctx.continue_pc.is_none() {
                    self.continue_patches.push((j, depth_idx));
                }
                Ok(())
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                let catch_slot = if self.is_top_level {
                    // Top-level try binds catch_var into global via a temp reg.
                    self.alloc_reg()
                } else {
                    self.bind_local(catch_var)
                };
                let push_idx = self.emit(Op::PushHandler {
                    catch_reg: catch_slot,
                    catch_pc: 0,
                    cleanup: crate::desugar::is_cleanup_var(catch_var),
                });
                self.try_depth += 1;
                self.compile_block(body, None)?;
                self.try_depth -= 1;
                self.emit(Op::PopHandler);
                let skip_catch = self.emit(Op::Jump(0));

                let catch_pc = self.current_pc();
                if let Op::PushHandler { catch_pc: p, .. } = &mut self.ops[push_idx] {
                    *p = catch_pc;
                }
                if self.is_top_level {
                    let gid = self.intern_global(catch_var);
                    self.emit(Op::StoreGlobal {
                        global: gid,
                        src: catch_slot,
                    });
                } else {
                    self.emit(Op::StoreLocal {
                        slot: catch_slot,
                        src: catch_slot,
                    });
                }
                self.cur_types.remove(catch_var);
                self.compile_block(catch_body, None)?;
                let after = self.current_pc();
                if let Op::Jump(t) = &mut self.ops[skip_catch] {
                    *t = after;
                }
                Ok(())
            }
            Stmt::Raise(expr) => {
                let r = self.compile_expr(expr)?;
                self.emit(if crate::desugar::is_cleanup_reraise(expr) {
                    Op::Reraise(r)
                } else {
                    Op::Raise(r)
                });
                Ok(())
            }
        }
    }

    fn compile_for_top_or_local(
        &mut self,
        var: &str,
        iter: &Expr,
        body: &[Stmt],
        is_top: bool,
    ) -> Result<(), String> {
        let var_reg = if is_top {
            self.alloc_reg()
        } else {
            self.bind_local(var)
        };
        let top_gid = if is_top {
            Some(self.intern_global(var))
        } else {
            None
        };

        let step_range = match iter {
            Expr::Call { callee, args } => match &**callee {
                Expr::Ident(n) if n == "range" => match args.as_slice() {
                    [lo, hi, st] => Some((lo, hi, st)),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        if let Some((lo, hi, st)) = step_range {
            let cur_reg = self.alloc_reg();
            let limit_reg = self.alloc_reg();
            let step_reg = self.alloc_reg();
            let saved = self.next_reg;
            let lo_reg = self.compile_expr(lo)?;
            let hi_reg = self.compile_expr(hi)?;
            let s_reg = self.compile_expr(st)?;
            let init_idx = self.emit(Op::ForRangeStepInit {
                var_reg,
                cur_reg,
                limit_reg,
                step_reg,
                lo_reg,
                hi_reg,
                s_reg,
                jump_end: 0,
            });
            self.next_reg = saved;

            let body_pc = self.current_pc();
            if let Some(gid) = top_gid {
                self.emit(Op::StoreGlobal {
                    global: gid,
                    src: var_reg,
                });
            }
            let break_base = self.break_patches.len();
            let cont_base = self.continue_patches.len();
            let loop_depth = self.loop_stack.len();
            self.loop_stack.push(LoopCtx {
                continue_pc: None,
                try_depth: self.try_depth,
            });
            self.compile_block(body, (!is_top).then_some(var_reg))?;
            self.loop_stack.pop();

            let step_pc = self.current_pc();
            self.emit(Op::ForRangeStepNext {
                var_reg,
                cur_reg,
                limit_reg,
                step_reg,
                jump_body: body_pc,
            });
            let end_pc = self.current_pc();
            if let Op::ForRangeStepInit { jump_end, .. } = &mut self.ops[init_idx] {
                *jump_end = end_pc;
            }
            for j in self.break_patches.drain(break_base..) {
                if let Op::Jump(t) = &mut self.ops[j] {
                    *t = end_pc;
                }
            }
            let mut keep_cont = Vec::new();
            for (j, d) in self.continue_patches.drain(cont_base..) {
                if d == loop_depth {
                    if let Op::Jump(t) = &mut self.ops[j] {
                        *t = step_pc;
                    }
                } else {
                    keep_cont.push((j, d));
                }
            }
            self.continue_patches.extend(keep_cont);
            return Ok(());
        }

        if let Expr::Range { lo, hi } = iter {
            let cur_reg = self.alloc_reg();
            let limit_reg = self.alloc_reg();
            let saved = self.next_reg;
            let lo_reg = self.compile_expr(lo)?;
            let hi_reg = self.compile_expr(hi)?;
            let init_idx = self.emit(Op::ForRangeInit {
                var_reg,
                cur_reg,
                limit_reg,
                lo_reg,
                hi_reg,
                jump_end: 0,
            });
            self.next_reg = saved;

            let body_pc = self.current_pc();
            if let Some(gid) = top_gid {
                self.emit(Op::StoreGlobal {
                    global: gid,
                    src: var_reg,
                });
            }
            let break_base = self.break_patches.len();
            let cont_base = self.continue_patches.len();
            let loop_depth = self.loop_stack.len();
            self.loop_stack.push(LoopCtx {
                continue_pc: None,
                try_depth: self.try_depth,
            });
            self.compile_block(body, (!is_top).then_some(var_reg))?;
            self.loop_stack.pop();

            let step_pc = self.current_pc();
            self.emit(Op::ForRangeStep {
                var_reg,
                cur_reg,
                limit_reg,
                jump_body: body_pc,
            });
            let end_pc = self.current_pc();
            if let Op::ForRangeInit { jump_end, .. } = &mut self.ops[init_idx] {
                *jump_end = end_pc;
            }
            for j in self.break_patches.drain(break_base..) {
                if let Op::Jump(t) = &mut self.ops[j] {
                    *t = end_pc;
                }
            }
            let mut keep_cont = Vec::new();
            for (j, d) in self.continue_patches.drain(cont_base..) {
                if d == loop_depth {
                    if let Op::Jump(t) = &mut self.ops[j] {
                        *t = step_pc;
                    }
                } else {
                    keep_cont.push((j, d));
                }
            }
            self.continue_patches.extend(keep_cont);
            return Ok(());
        }

        let vec_reg = self.alloc_reg();
        let idx_reg = self.alloc_reg();
        let saved = self.next_reg;
        let iter_reg = self.compile_expr(iter)?;
        self.emit(Op::IterInit {
            iter_reg,
            vec_reg,
            idx_reg,
        });
        self.next_reg = saved;

        let head_pc = self.current_pc();
        let next_idx = self.emit(Op::IterNext {
            vec_reg,
            idx_reg,
            var_reg,
            jump_end: 0,
        });
        if let Some(gid) = top_gid {
            self.emit(Op::StoreGlobal {
                global: gid,
                src: var_reg,
            });
        }
        let break_base = self.break_patches.len();
        let cont_base = self.continue_patches.len();
        self.loop_stack.push(LoopCtx {
            continue_pc: Some(head_pc),
            try_depth: self.try_depth,
        });
        self.compile_block(body, (!is_top).then_some(var_reg))?;
        self.loop_stack.pop();
        self.emit(Op::Jump(head_pc));
        let end_pc = self.current_pc();
        if let Op::IterNext { jump_end, .. } = &mut self.ops[next_idx] {
            *jump_end = end_pc;
        }
        for j in self.break_patches.drain(break_base..) {
            if let Op::Jump(t) = &mut self.ops[j] {
                *t = end_pc;
            }
        }
        for (j, _) in self.continue_patches.drain(cont_base..) {
            if let Op::Jump(t) = &mut self.ops[j] {
                *t = head_pc;
            }
        }
        Ok(())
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

    fn compile_expr(&mut self, expr: &Expr) -> Result<u16, String> {
        Self::check_expr_supported(expr)?;
        if matches!(expr, Expr::Deref(_) | Expr::Field { .. } | Expr::Index { .. }) {
            if let Some(acc) = self.c_access(expr)? {
                let root = acc.by_value_root().map(str::to_string);
                let Some(root) = root else {
                    let (base, idx) = self.c_access_operands(&acc)?;
                    let dst = self.alloc_reg();
                    self.emit(Op::CLoad { dst, base, idx, acc: Box::new(acc) });
                    return Ok(dst);
                };
                let dst = self.alloc_reg();
                let ordinary = self.emit_c_memory_test(&acc)?;
                let (base, idx) = self.c_access_operands(&acc)?;
                self.emit(Op::CLoad { dst, base, idx, acc: Box::new(acc) });
                let end = self.emit(Op::Jump(0));
                let here = self.current_pc();
                self.patch_false_jump(ordinary, here);
                let src = self.without_c_type(&root, |c| c.compile_expr(expr))?;
                self.emit(Op::Move { dst, src });
                self.patch_jump(end);
                return Ok(dst);
            }
            if matches!(expr, Expr::Deref(_)) {
                return Err(
                    "dereference '*' requires a typed pointer (*T); use mem.read_* for untyped ptr"
                        .into(),
                );
            }
        }
        match expr {
            Expr::Int(n) => {
                let dst = self.alloc_reg();
                self.emit(Op::LoadInt { dst, val: *n });
                Ok(dst)
            }
            Expr::Await(_) => Err("unsupported in vm: unlowered await".into()),
            Expr::Float(x) => {
                let idx = self.add_const(Value::Float(*x));
                let dst = self.alloc_reg();
                self.emit(Op::LoadConst { dst, idx });
                Ok(dst)
            }
            Expr::Str(s) => {
                let idx = self.add_const(Value::Str(Rc::clone(s)));
                let dst = self.alloc_reg();
                self.emit(Op::LoadConst { dst, idx });
                Ok(dst)
            }
            Expr::ByteStr(b) => {
                let idx = self.add_const(Value::Str(Rc::new(
                    String::from_utf8_lossy(b).into_owned(),
                )));
                let dst = self.alloc_reg();
                self.emit(Op::LoadConst { dst, idx });
                Ok(dst)
            }
            Expr::Bool(b) => {
                let dst = self.alloc_reg();
                self.emit(Op::LoadBool { dst, val: *b });
                Ok(dst)
            }
            Expr::Nil => {
                let dst = self.alloc_reg();
                self.emit(Op::LoadNil { dst });
                Ok(dst)
            }
            Expr::SelfExpr => {
                if !self.is_top_level {
                    if let Some(&slot) = self.locals.get("self") {
                        let dst = self.alloc_reg();
                        let name = self.intern_name("self");
                        self.emit(Op::LoadLocal { dst, slot, name });
                        return Ok(dst);
                    }
                }
                Err("self not in scope".into())
            }
            Expr::Ident(name_str) => {
                let dst = self.alloc_reg();
                let name = self.intern_name(name_str);
                if !self.is_top_level {
                    if let Some(&slot) = self.locals.get(name_str) {
                        self.emit(Op::LoadLocal { dst, slot, name });
                        return Ok(dst);
                    }
                }
                let global = self.shared.global_ids.get(name_str).copied().or_else(|| {
                    Some(CompiledProgram::intern_global(
                        self.shared.global_ids,
                        name_str,
                    ))
                });
                let fn_id = self.shared.fn_ids.get(name_str).copied();
                self.emit(Op::LoadName {
                    dst,
                    global,
                    fn_id,
                    name,
                });
                Ok(dst)
            }
            Expr::Unary { op, expr } => {
                let src = self.compile_expr(expr)?;
                let dst = self.alloc_reg();
                match op {
                    UnOp::Neg => self.emit(Op::Neg { dst, src }),
                    UnOp::Not => self.emit(Op::Not { dst, src }),
                    UnOp::BitNot => self.emit(Op::BitNot { dst, src }),
                };
                Ok(dst)
            }
            Expr::Cast { expr, ty } => {
                let src = self.compile_expr(expr)?;
                let dst = self.alloc_reg();
                self.emit(Op::Cast {
                    dst,
                    src,
                    ty: Box::new(ty.clone()),
                });
                Ok(dst)
            }
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let cabi = crate::cabi::CLayout::default();
                let v = crate::cabi::eval_layout_intrinsic(expr, &cabi, &HashMap::new())?
                    .ok_or_else(|| "unsupported in vm: layout intrinsic".to_string())?;
                let dst = self.alloc_reg();
                self.emit(Op::LoadInt { dst, val: v });
                Ok(dst)
            }
            Expr::Binary { op, lhs, rhs } => match op {
                BinOp::And => {
                    let dst = self.alloc_reg();
                    let lr = self.compile_expr(lhs)?;
                    let truth = self.alloc_reg();
                    self.emit(Op::IsTruthy { dst: truth, src: lr });
                    let jf = self.emit(Op::JumpIfFalse {
                        cond: truth,
                        target: 0,
                    });
                    let rr = self.compile_expr(rhs)?;
                    self.emit(Op::IsTruthy { dst, src: rr });
                    let jend = self.emit(Op::Jump(0));
                    let fpc = self.current_pc();
                    if let Op::JumpIfFalse { target, .. } = &mut self.ops[jf] {
                        *target = fpc;
                    }
                    self.emit(Op::LoadBool { dst, val: false });
                    let end_pc = self.current_pc();
                    if let Op::Jump(t) = &mut self.ops[jend] {
                        *t = end_pc;
                    }
                    Ok(dst)
                }
                BinOp::Or => {
                    let dst = self.alloc_reg();
                    let lr = self.compile_expr(lhs)?;
                    let truth = self.alloc_reg();
                    self.emit(Op::IsTruthy { dst: truth, src: lr });
                    let jt = self.emit(Op::JumpIfTrue {
                        cond: truth,
                        target: 0,
                    });
                    let rr = self.compile_expr(rhs)?;
                    self.emit(Op::IsTruthy { dst, src: rr });
                    let jend = self.emit(Op::Jump(0));
                    let tpc = self.current_pc();
                    if let Op::JumpIfTrue { target, .. } = &mut self.ops[jt] {
                        *target = tpc;
                    }
                    self.emit(Op::LoadBool { dst, val: true });
                    let end_pc = self.current_pc();
                    if let Op::Jump(t) = &mut self.ops[jend] {
                        *t = end_pc;
                    }
                    Ok(dst)
                }
                BinOp::Coalesce => {
                    let dst = self.alloc_reg();
                    let lr = self.compile_expr(lhs)?;
                    let jnn = self.emit(Op::JumpIfNotNil { src: lr, target: 0 });
                    let rr = self.compile_expr(rhs)?;
                    self.emit(Op::Move { dst, src: rr });
                    let jend = self.emit(Op::Jump(0));
                    let nnpc = self.current_pc();
                    if let Op::JumpIfNotNil { target, .. } = &mut self.ops[jnn] {
                        *target = nnpc;
                    }
                    self.emit(Op::Move { dst, src: lr });
                    let end_pc = self.current_pc();
                    if let Op::Jump(t) = &mut self.ops[jend] {
                        *t = end_pc;
                    }
                    Ok(dst)
                }
                _ => {
                    // The left operand is read when the op runs, after the
                    // right one is evaluated, so it may be read in place only
                    // if evaluating the right one cannot assign locals.
                    let l = if writes_no_locals(rhs) {
                        self.operand(lhs)?
                    } else {
                        self.compile_expr(lhs)?
                    };
                    if let Expr::Int(n) = &**rhs {
                        if has_int_fast_path(*op) {
                            let dst = self.alloc_reg();
                            self.emit(Op::BinOpImm { dst, op: *op, lhs: l, imm: *n });
                            return Ok(dst);
                        }
                    }
                    let r = self.operand(rhs)?;
                    let dst = self.alloc_reg();
                    self.emit(Op::BinOp {
                        dst,
                        op: *op,
                        lhs: l,
                        rhs: r,
                    });
                    Ok(dst)
                }
            },
            Expr::IfElse { cond, then, els } => {
                let dst = self.alloc_reg();
                let cr = self.compile_expr(cond)?;
                let jf = self.emit(Op::JumpIfFalse {
                    cond: cr,
                    target: 0,
                });
                let tr = self.compile_expr(then)?;
                self.emit(Op::Move { dst, src: tr });
                let jend = self.emit(Op::Jump(0));
                let epc = self.current_pc();
                if let Op::JumpIfFalse { target, .. } = &mut self.ops[jf] {
                    *target = epc;
                }
                let er = self.compile_expr(els)?;
                self.emit(Op::Move { dst, src: er });
                let end_pc = self.current_pc();
                if let Op::Jump(t) = &mut self.ops[jend] {
                    *t = end_pc;
                }
                Ok(dst)
            }
            Expr::FStr(parts) => {
                let mut compiled = Vec::with_capacity(parts.len());
                for p in parts {
                    match p {
                        FStrPart::Lit(s) => compiled.push(FPartCompiled::Lit(s.clone())),
                        FStrPart::Expr(ex) => {
                            let r = self.compile_expr(ex)?;
                            compiled.push(FPartCompiled::Reg(r));
                        }
                    }
                }
                let dst = self.alloc_reg();
                self.emit(Op::FormatStr {
                    dst,
                    parts: compiled.into_boxed_slice(),
                });
                Ok(dst)
            }
            Expr::List(elems) => {
                let start = self.next_reg;
                let len = elems.len() as u16;
                self.next_reg = self.next_reg.saturating_add(len);
                if self.next_reg > self.max_regs {
                    self.max_regs = self.next_reg;
                }
                for (i, ex) in elems.iter().enumerate() {
                    let r = self.compile_expr(ex)?;
                    self.move_result(ex, r, start + i as u16);
                }
                let dst = self.alloc_reg();
                self.emit(Op::BuildList { dst, start, len });
                Ok(dst)
            }
            Expr::Map(pairs) => {
                let start = self.next_reg;
                let n = pairs.len() as u16;
                self.next_reg = self.next_reg.saturating_add(n * 2);
                if self.next_reg > self.max_regs {
                    self.max_regs = self.next_reg;
                }
                for (i, (k, v)) in pairs.iter().enumerate() {
                    let kr = self.compile_expr(k)?;
                    let vr = self.compile_expr(v)?;
                    self.emit(Op::Move {
                        dst: start + (i as u16) * 2,
                        src: kr,
                    });
                    self.emit(Op::Move {
                        dst: start + (i as u16) * 2 + 1,
                        src: vr,
                    });
                }
                let dst = self.alloc_reg();
                self.emit(Op::BuildMap {
                    dst,
                    start,
                    pairs: n,
                });
                Ok(dst)
            }
            Expr::Range { lo, hi } => {
                let lr = self.compile_expr(lo)?;
                let hr = self.compile_expr(hi)?;
                let dst = self.alloc_reg();
                self.emit(Op::BuildRange {
                    dst,
                    lo: lr,
                    hi: hr,
                });
                Ok(dst)
            }
            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => {
                let dst = self.alloc_reg();
                self.emit(Op::BuildList {
                    dst,
                    start: 0,
                    len: 0,
                });
                let iter_reg = self.compile_expr(iter)?;
                let vec_reg = self.alloc_reg();
                let idx_reg = self.alloc_reg();
                self.emit(Op::IterInit {
                    iter_reg,
                    vec_reg,
                    idx_reg,
                });
                let prev_local = self.locals.remove(var);
                let var_reg = self.alloc_reg();
                self.locals.insert(var.clone(), var_reg);

                let head_pc = self.current_pc();
                let next_idx = self.emit(Op::IterNext {
                    vec_reg,
                    idx_reg,
                    var_reg,
                    jump_end: 0,
                });
                // Top-level code reads names as globals (locals are not
                // consulted there), so publish the variable as a `for` loop
                // does. Lowering gives it a fresh name (`#compN`, `#mfN`),
                // so no user binding is touched.
                if self.is_top_level {
                    let gid = self.intern_global(var);
                    self.emit(Op::StoreGlobal { global: gid, src: var_reg });
                }
                let skip_jump = if let Some(c) = cond {
                    let cr = self.compile_expr(c)?;
                    Some(self.emit(Op::JumpIfFalse {
                        cond: cr,
                        target: 0,
                    }))
                } else {
                    None
                };
                let er = self.compile_expr(elem)?;
                self.emit(Op::ListPush {
                    list_reg: dst,
                    val_reg: er,
                });
                if let Some(sj) = skip_jump {
                    let cont_pc = self.current_pc();
                    if let Op::JumpIfFalse { target, .. } = &mut self.ops[sj] {
                        *target = cont_pc;
                    }
                }
                self.emit(Op::Jump(head_pc));
                let end_pc = self.current_pc();
                if let Op::IterNext { jump_end, .. } = &mut self.ops[next_idx] {
                    *jump_end = end_pc;
                }
                self.locals.remove(var);
                if let Some(old) = prev_local {
                    self.locals.insert(var.clone(), old);
                }
                Ok(dst)
            }
            Expr::Index { obj, index } => {
                let o = if writes_no_locals(index) {
                    self.operand(obj)?
                } else {
                    self.compile_expr(obj)?
                };
                let i = self.operand(index)?;
                let dst = self.alloc_reg();
                self.emit(Op::GetIndex {
                    dst,
                    obj: o,
                    idx: i,
                });
                Ok(dst)
            }
            Expr::Slice { obj, lo, hi } => {
                let o = self.compile_expr(obj)?;
                let lr = match lo {
                    Some(e) => Some(self.compile_expr(e)?),
                    None => None,
                };
                let hr = match hi {
                    Some(e) => Some(self.compile_expr(e)?),
                    None => None,
                };
                let dst = self.alloc_reg();
                self.emit(Op::Slice {
                    dst,
                    obj: o,
                    lo: lr,
                    hi: hr,
                });
                Ok(dst)
            }
            Expr::Field { obj, name } => {
                if let Some((slot, vname)) = self.local_slot_of(obj) {
                    let field = self.intern_name(name);
                    let dst = self.alloc_reg();
                    self.emit(Op::GetFieldLocal {
                        dst,
                        slot,
                        name: vname,
                        field,
                    });
                    return Ok(dst);
                }
                let o = self.compile_expr(obj)?;
                let field = self.intern_name(name);
                let dst = self.alloc_reg();
                self.emit(Op::GetField { dst, obj: o, field });
                Ok(dst)
            }
            Expr::NamedCall { callee, args } => {
                let name = match &**callee {
                    Expr::Ident(n) => n.clone(),
                    _ => return Err("named call requires a type name".into()),
                };
                let struct_id = self
                    .shared
                    .struct_ids
                    .get(&name)
                    .copied()
                    .ok_or_else(|| format!("no struct named '{}'", name))?;
                let mut fregs = Vec::with_capacity(args.len());
                for (fname, fexpr) in args {
                    let fid = self.intern_name(fname);
                    let fr = self.compile_expr(fexpr)?;
                    fregs.push((fid, fr));
                }
                let dst = self.alloc_reg();
                self.emit(Op::CallNamedStruct {
                    dst,
                    struct_id,
                    fields: fregs.into_boxed_slice(),
                });
                Ok(dst)
            }
            Expr::Closure { fn_name, captures } => {
                let fn_id = self
                    .shared
                    .fn_ids
                    .get(fn_name)
                    .copied()
                    .ok_or_else(|| format!("undefined lifted closure: {}", fn_name))?;
                let cap_count = captures.len() as u16;
                let cap_start = self.next_reg;
                self.next_reg = self.next_reg.saturating_add(cap_count);
                if self.next_reg > self.max_regs {
                    self.max_regs = self.next_reg;
                }
                for (i, c) in captures.iter().enumerate() {
                    let r = self.compile_expr(c)?;
                    self.move_result(c, r, cap_start + i as u16);
                }
                let dst = self.alloc_reg();
                self.emit(Op::MakeClosure {
                    dst,
                    fn_id,
                    cap_start,
                    cap_count,
                });
                Ok(dst)
            }
            Expr::Call { callee, args } => {
                let argc = args.len() as u16;
                let arg_start = self.next_reg;
                self.next_reg = self.next_reg.saturating_add(argc);
                if self.next_reg > self.max_regs {
                    self.max_regs = self.next_reg;
                }
                for (i, a) in args.iter().enumerate() {
                    let r = self.compile_expr(a)?;
                    self.move_result(a, r, arg_start + i as u16);
                }
                let dst = self.alloc_reg();
                if let Expr::Ident(cname) = &**callee {
                    let is_shadowed_local =
                        !self.is_top_level && self.locals.contains_key(cname);
                    if !is_shadowed_local {
                        if let Some(&sid) = self.shared.struct_ids.get(cname) {
                            self.emit(Op::NewStructPositional {
                                dst,
                                struct_id: sid,
                                arg_start,
                                argc,
                            });
                            return Ok(dst);
                        }
                        if is_builtin_fn_name(cname) {
                            let name = self.intern_name(cname);
                            self.emit(Op::CallBuiltin {
                                dst,
                                name,
                                arg_start,
                                argc,
                            });
                            return Ok(dst);
                        }
                        if !self.shared.global_ids.contains_key(cname) {
                            if let Some(&extern_id) = self.shared.extern_ids.get(cname) {
                                self.emit(Op::CallExtern {
                                    dst,
                                    extern_id,
                                    arg_start,
                                    argc,
                                });
                                return Ok(dst);
                            }
                            if let Some(&fn_id) = self.shared.fn_ids.get(cname) {
                                self.emit(Op::CallDirect {
                                    dst,
                                    fn_id,
                                    arg_start,
                                    argc,
                                });
                                return Ok(dst);
                            }
                        }
                    }
                }
                let callee_r = self.compile_expr(callee)?;
                self.emit(Op::CallValue {
                    dst,
                    callee: callee_r,
                    arg_start,
                    argc,
                });
                Ok(dst)
            }
            Expr::Method { obj, name, args } => {
                // Any stdlib module name may be a module call: an unknown
                // function then reports "math: no function ..." at run time,
                // as the interpreter does, instead of "undefined variable: math".
                let module = match &**obj {
                    Expr::Ident(m)
                        if crate::builtins::is_module(m) || (m == "parallel" && name == "for_range") =>
                    {
                        Some(m)
                    }
                    _ => None,
                };
                // The receiver comes first: an argument may replace the field
                // or variable it was read from.
                let recv = match module {
                    Some(_) => None,
                    None => Some(self.compile_expr(obj)?),
                };
                let argc = args.len() as u16;
                let arg_start = self.next_reg;
                self.next_reg = self.next_reg.saturating_add(argc);
                if self.next_reg > self.max_regs {
                    self.max_regs = self.next_reg;
                }
                for (i, a) in args.iter().enumerate() {
                    let r = self.compile_expr(a)?;
                    self.move_result(a, r, arg_start + i as u16);
                }
                let method = self.intern_name(name);
                let dst = self.alloc_reg();

                if let Some(m) = module {
                    let local_slot = if !self.is_top_level {
                        self.locals.get(m).copied()
                    } else {
                        None
                    };
                    let global_slot = self.shared.global_ids.get(m).copied();
                    let module_name = self.intern_name(m);
                    self.emit(Op::CallModuleOrMethod {
                        dst,
                        obj: None,
                        module_name,
                        global_slot,
                        local_slot,
                        method,
                        arg_start,
                        argc,
                        may_be_module: true,
                    });
                    return Ok(dst);
                }

                let module_name = self.intern_name("");
                self.emit(Op::CallModuleOrMethod {
                    dst,
                    obj: recv,
                    module_name,
                    global_slot: None,
                    local_slot: None,
                    method,
                    arg_start,
                    argc,
                    may_be_module: false,
                });
                Ok(dst)
            }
            Expr::Deref(_)
            | Expr::AddrOf(_)
            | Expr::Zeroed
            | Expr::Utf16Str(_)
            | Expr::InlineAsm { .. }
            | Expr::TypeApp { .. }
            | Expr::Lambda { .. } => unreachable!(),
        }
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

fn is_builtin_fn_name(name: &str) -> bool {
    matches!(
        name,
        "print"
            | "len"
            | "str"
            | "int"
            | "float"
            | "ord"
            | "chr"
            | "is_digit"
            | "is_alpha"
            | "is_space"
            | "input"
            | "abs"
            | "round"
            | "sum"
            | "drop"
            | "likely"
            | "unlikely"
            | "min"
            | "max"
            | "exit"
            | "assert"
            | "type"
            | "range"
            | "enumerate"
            | "zip"
    )
}

fn compile_program(prog: &Program) -> Result<CompiledProgram, String> {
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
        for s in &fdef.body {
            fc.compile_stmt(s)?;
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
        top_fc.compile_stmt(s)?;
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
    let compiled = match compile_program(prog) {
        Ok(c) => c,
        Err(e) => return (Err(e), 0, Vec::new()),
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
    msg: Rc<String>,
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
                chunk.name, chunk.param_count, nargs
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
                chunk.name,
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
            .ok_or_else(|| format!("undefined function: {}", def.name))? as usize;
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
                def.name,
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

    #[inline(always)]
    fn exec_chunk(
        &mut self,
        chunk: &Chunk,
        mut args: Vec<Value>,
        tail_fn_id: Option<usize>,
    ) -> Result<Value, String> {
        let mut init = self.init_pool.pop().unwrap_or_default();
        let nargs = args.len();
        let nregs = chunk.num_regs.max(nargs);
        args.resize_with(nregs, || Value::Nil);
        init.clear();
        init.resize(nregs, false);
        init[..nargs].fill(true);
        let r = self.exec_chunk_body(chunk, &mut args[..], &mut init[..], tail_fn_id);
        if self.init_pool.len() < 64 {
            self.init_pool.push(init);
        }
        // Drop the frame's values now (releasing what they reference), then
        // keep the buffer for the next call. Only heap values need a drop:
        // releasing them first leaves scalars, which own nothing, so the
        // length can be reset without the per-element drop call (PERF-25).
        for v in args.iter_mut() {
            if !v.is_scalar() {
                *v = Value::Nil;
            }
        }
        // SAFETY: every element is now a scalar (Int, Float, Bool or Nil),
        // which has no destructor, so forgetting them leaks nothing.
        unsafe { args.set_len(0) };
        if self.reg_pool.len() < 64 && args.capacity() <= 4096 {
            self.reg_pool.push(args);
        }
        r
    }

    #[inline(never)]
    fn exec_chunk_body(
        &mut self,
        chunk: &Chunk,
        regs: &mut [Value],
        init: &mut [bool],
        _tail_fn_id: Option<usize>,
    ) -> Result<Value, String> {
        // The caller sized both slices to the callee's register count, with
        // the arguments first and their init flags set.
        let mut handlers: Vec<(u16, usize, bool)> = Vec::new();
        // Errors whose cleanup is running in this frame, innermost last.
        let mut cleanups: Vec<CaughtError> = Vec::new();
        let mut pc: usize = 0;

        'dispatch: loop {
            let op = match chunk.ops.get(pc) {
                Some(op) => op,
                None => return Ok(Value::Nil),
            };
            pc += 1;

            let mut reraised = false;
            let step_res: Result<Option<Value>, String> = 'op: {
                // `?` would return from exec_chunk_body and skip the try
                // handlers below; vm_try! hands the error to them instead.
                macro_rules! vm_try {
                    ($l:lifetime, $e:expr) => {
                        match $e {
                            Ok(v) => v,
                            Err(err) => break $l Err(err),
                        }
                    };
                }
                match op {
                Op::Move { dst, src } => {
                    let v__ = regs[*src as usize].clone();
                    Value::store(&mut regs[*dst as usize], v__);
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::LoadConst { dst, idx } => {
                    Value::store(&mut regs[*dst as usize], self.prog.consts[*idx as usize].clone());
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::LoadInt { dst, val } => {
                    Value::store(&mut regs[*dst as usize], Value::Int(*val));
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::LoadBool { dst, val } => {
                    Value::store(&mut regs[*dst as usize], Value::Bool(*val));
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::LoadNil { dst } => {
                    Value::store(&mut regs[*dst as usize], Value::Nil);
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::LoadLocal { dst, slot, name } => {
                    if !init[*slot as usize] {
                        Err(format!("undefined variable: {}", self.prog.names[*name as usize]))
                    } else {
                        let v__ = regs[*slot as usize].clone();
                        Value::store(&mut regs[*dst as usize], v__);
                        init[*dst as usize] = true;
                        Ok(None)
                    }
                }
                Op::StoreLocal { slot, src } => {
                    let v__ = regs[*src as usize].clone();
                    Value::store(&mut regs[*slot as usize], v__);
                    init[*slot as usize] = true;
                    Ok(None)
                }
                Op::LoadName {
                    dst,
                    global,
                    fn_id,
                    name,
                } => {
                    if let Some(gid) = global {
                        if let Some(v) = self.globals.borrow().get(*gid as usize).and_then(Option::as_ref) {
                            Value::store(&mut regs[*dst as usize], v.clone());
                            init[*dst as usize] = true;
                            Ok(None)
                        } else if let Some(fid) = fn_id {
                            Value::store(&mut regs[*dst as usize], Value::Func(
                                Rc::clone(&self.prog.fn_defs[*fid as usize]),
                                Rc::new(Vec::new()),
                            ));
                            init[*dst as usize] = true;
                            Ok(None)
                        } else {
                            Err(format!(
                                "undefined variable: {}",
                                self.prog.names[*name as usize]
                            ))
                        }
                    } else if let Some(fid) = fn_id {
                        Value::store(&mut regs[*dst as usize], Value::Func(
                            Rc::clone(&self.prog.fn_defs[*fid as usize]),
                            Rc::new(Vec::new()),
                        ));
                        init[*dst as usize] = true;
                        Ok(None)
                    } else {
                        Err(format!(
                            "undefined variable: {}",
                            self.prog.names[*name as usize]
                        ))
                    }
                }
                Op::StoreGlobal { global, src } => {
                    let g = *global as usize;
                    let v = regs[*src as usize].clone();
                    let v = match self.global_narrow.get(g) {
                        Some(Some(ty)) => crate::interp::narrow_static(ty, v),
                        _ => v,
                    };
                    let mut globals = self.globals.borrow_mut();
                    if g >= globals.len() {
                        globals.resize(g + 1, None);
                    }
                    globals[g] = Some(v);
                    Ok(None)
                }
                Op::Neg { dst, src } => {
                    let v = regs[*src as usize].clone();
                    if let Some(res) = self.try_dunder(v.clone(), "__neg__", Vec::new()) {
                        Value::store(&mut regs[*dst as usize], vm_try!('op, res));
                        init[*dst as usize] = true;
                        Ok(None)
                    } else {
                        match &v {
                            Value::Int(n) => {
                                Value::store(&mut regs[*dst as usize], Value::Int(n.wrapping_neg()));
                                init[*dst as usize] = true;
                                Ok(None)
                            }
                            Value::Float(x) => {
                                Value::store(&mut regs[*dst as usize], Value::Float(-*x));
                                init[*dst as usize] = true;
                                Ok(None)
                            }
                            _ => Err("bad operand to unary operator".into()),
                        }
                    }
                }
                Op::Not { dst, src } => {
                    let v = regs[*src as usize].clone();
                    match &v {
                        Value::Bool(b) => {
                            Value::store(&mut regs[*dst as usize], Value::Bool(!*b));
                            init[*dst as usize] = true;
                            Ok(None)
                        }
                        Value::Struct { .. } => {
                            let truth = vm_try!('op, self.value_truthy(&v));
                            Value::store(&mut regs[*dst as usize], Value::Bool(!truth));
                            init[*dst as usize] = true;
                            Ok(None)
                        }
                        _ => Err("bad operand to unary operator".into()),
                    }
                }
                Op::BitNot { dst, src } => {
                    let v = regs[*src as usize].clone();
                    if let Some(res) = self.try_dunder(v.clone(), "__bitnot__", Vec::new()) {
                        Value::store(&mut regs[*dst as usize], vm_try!('op, res));
                        init[*dst as usize] = true;
                        Ok(None)
                    } else {
                        match &v {
                            Value::Int(n) => {
                                Value::store(&mut regs[*dst as usize], Value::Int(!*n));
                                init[*dst as usize] = true;
                                Ok(None)
                            }
                            _ => Err("bad operand to unary operator".into()),
                        }
                    }
                }
                Op::Cast { dst, src, ty } => {
                    let v = &regs[*src as usize];
                    let out = match (v, &**ty) {
                        (Value::Int(n), Type::Named(t))
                            if t == "f32" || t == "f64" || t == "float" =>
                        {
                            Value::Float(*n as f64)
                        }
                        (Value::Float(f), Type::Named(t))
                            if matches!(
                                t.as_str(),
                                "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "int"
                            ) =>
                        {
                            Value::Int(*f as i64)
                        }
                        (Value::Int(n), Type::Named(t)) if t == "u8" => {
                            Value::Int((*n as u8) as i64)
                        }
                        (Value::Int(n), Type::Named(t)) if t == "i8" => {
                            Value::Int((*n as i8) as i64)
                        }
                        (Value::Int(n), Type::Named(t)) if t == "u16" => {
                            Value::Int((*n as u16) as i64)
                        }
                        (Value::Int(n), Type::Named(t)) if t == "i16" => {
                            Value::Int((*n as i16) as i64)
                        }
                        (Value::Int(n), Type::Named(t)) if t == "u32" => {
                            Value::Int((*n as u32) as i64)
                        }
                        (Value::Int(n), Type::Named(t)) if t == "i32" => {
                            Value::Int((*n as i32) as i64)
                        }
                        _ => v.clone(),
                    };
                    Value::store(&mut regs[*dst as usize], out);
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::BinOp { dst, op, lhs, rhs } => {
                    let lv = &regs[*lhs as usize];
                    let rv = &regs[*rhs as usize];
                    let v = match fast_binop(*op, lv, rv) {
                        Some(v) => v,
                        None => vm_try!('op, self.binop_generic(*op, lv, rv)),
                    };
                    Value::store(&mut regs[*dst as usize], v);
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::BinOpImm { dst, op, lhs, imm } => {
                    let lv = &regs[*lhs as usize];
                    let v = match lv {
                        Value::Int(a) => int_binop_imm(*op, *a, *imm),
                        _ => vm_try!('op, self.binop_generic(*op, lv, &Value::Int(*imm))),
                    };
                    Value::store(&mut regs[*dst as usize], v);
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::JumpIfNotCmp { op, lhs, rhs, target } => {
                    let lv = &regs[*lhs as usize];
                    let rv = &regs[*rhs as usize];
                    let holds = match (lv, rv) {
                        (Value::Int(a), Value::Int(b)) => int_cmp(*op, *a, *b),
                        _ => {
                            let v = match fast_binop(*op, lv, rv) {
                                Some(v) => v,
                                None => vm_try!('op, self.binop_generic(*op, lv, rv)),
                            };
                            vm_try!('op, self.value_truthy(&v))
                        }
                    };
                    if !holds {
                        pc = *target;
                    }
                    Ok(None)
                }
                Op::JumpIfNotCmpImm { op, lhs, imm, target } => {
                    let lv = &regs[*lhs as usize];
                    let holds = match lv {
                        Value::Int(a) => int_cmp(*op, *a, *imm),
                        _ => {
                            let rv = Value::Int(*imm);
                            let v = match fast_binop(*op, lv, &rv) {
                                Some(v) => v,
                                None => vm_try!('op, self.binop_generic(*op, lv, &rv)),
                            };
                            vm_try!('op, self.value_truthy(&v))
                        }
                    };
                    if !holds {
                        pc = *target;
                    }
                    Ok(None)
                }
                Op::IsTruthy { dst, src } => {
                    let v = regs[*src as usize].clone();
                    match self.value_truthy(&v) {
                        Ok(b) => {
                            Value::store(&mut regs[*dst as usize], Value::Bool(b));
                            init[*dst as usize] = true;
                            Ok(None)
                        }
                        Err(e) => Err(e),
                    }
                }
                Op::Jump(t) => {
                    // Loop back-edges (and if/else exits): no container is
                    // borrowed here, so the cycle collector may run.
                    crate::cycles::safepoint();
                    pc = *t;
                    Ok(None)
                }
                Op::JumpIfFalse { cond, target } => {
                    let v = regs[*cond as usize].clone();
                    match self.value_truthy(&v) {
                        Ok(false) => {
                            pc = *target;
                            Ok(None)
                        }
                        Ok(true) => Ok(None),
                        Err(e) => Err(e),
                    }
                }
                Op::JumpIfTrue { cond, target } => {
                    let v = regs[*cond as usize].clone();
                    match self.value_truthy(&v) {
                        Ok(true) => {
                            pc = *target;
                            Ok(None)
                        }
                        Ok(false) => Ok(None),
                        Err(e) => Err(e),
                    }
                }
                Op::JumpIfNotNil { src, target } => {
                    if !matches!(regs[*src as usize], Value::Nil) {
                        pc = *target;
                    }
                    Ok(None)
                }
                Op::ForRangeInit {
                    var_reg,
                    cur_reg,
                    limit_reg,
                    lo_reg,
                    hi_reg,
                    jump_end,
                } => match (&regs[*lo_reg as usize], &regs[*hi_reg as usize]) {
                    (Value::Int(lo), Value::Int(hi)) => {
                        let (lo, hi) = (*lo, *hi);
                        if lo >= hi {
                            pc = *jump_end;
                            Ok(None)
                        } else {
                            Value::store(&mut regs[*cur_reg as usize], Value::Int(lo));
                            Value::store(&mut regs[*limit_reg as usize], Value::Int(hi));
                            Value::store(&mut regs[*var_reg as usize], Value::Int(lo));
                            init[*var_reg as usize] = true;
                            Ok(None)
                        }
                    }
                    _ => Err("range bounds must be ints".into()),
                },
                Op::ForRangeStep {
                    var_reg,
                    cur_reg,
                    limit_reg,
                    jump_body,
                } => {
                    let cur = match regs[*cur_reg as usize] {
                        Value::Int(n) => n,
                        _ => unreachable!(),
                    };
                    let hi = match regs[*limit_reg as usize] {
                        Value::Int(n) => n,
                        _ => unreachable!(),
                    };
                    let next = cur.wrapping_add(1);
                    if next < hi {
                        Value::store(&mut regs[*cur_reg as usize], Value::Int(next));
                        Value::store(&mut regs[*var_reg as usize], Value::Int(next));
                        crate::cycles::safepoint();
                        pc = *jump_body;
                    }
                    Ok(None)
                }
                Op::ForRangeStepInit {
                    var_reg,
                    cur_reg,
                    limit_reg,
                    step_reg,
                    lo_reg,
                    hi_reg,
                    s_reg,
                    jump_end,
                } => match (
                    &regs[*lo_reg as usize],
                    &regs[*hi_reg as usize],
                    &regs[*s_reg as usize],
                ) {
                    (Value::Int(lo), Value::Int(hi), Value::Int(st)) => {
                        let (lo, hi, st) = (*lo, *hi, *st);
                        if st == 0 {
                            break 'op Err("range(): step must not be zero".into());
                        }
                        if (st > 0 && lo >= hi) || (st < 0 && lo <= hi) {
                            pc = *jump_end;
                            Ok(None)
                        } else {
                            Value::store(&mut regs[*cur_reg as usize], Value::Int(lo));
                            Value::store(&mut regs[*limit_reg as usize], Value::Int(hi));
                            Value::store(&mut regs[*step_reg as usize], Value::Int(st));
                            Value::store(&mut regs[*var_reg as usize], Value::Int(lo));
                            init[*var_reg as usize] = true;
                            Ok(None)
                        }
                    }
                    _ => Err("range() takes 1, 2, or 3 ints".into()),
                },
                Op::ForRangeStepNext {
                    var_reg,
                    cur_reg,
                    limit_reg,
                    step_reg,
                    jump_body,
                } => {
                    let Value::Int(cur) = regs[*cur_reg as usize] else {
                        unreachable!()
                    };
                    let Value::Int(hi) = regs[*limit_reg as usize] else {
                        unreachable!()
                    };
                    let Value::Int(st) = regs[*step_reg as usize] else {
                        unreachable!()
                    };
                    let next = cur.wrapping_add(st);
                    if (st > 0 && next < hi) || (st < 0 && next > hi) {
                        Value::store(&mut regs[*cur_reg as usize], Value::Int(next));
                        Value::store(&mut regs[*var_reg as usize], Value::Int(next));
                        crate::cycles::safepoint();
                        pc = *jump_body;
                    }
                    Ok(None)
                }
                Op::IterInit {
                    iter_reg,
                    vec_reg,
                    idx_reg,
                } => {
                    let raw = regs[*iter_reg as usize].clone();
                    if matches!(raw, Value::Struct { .. }) {
                        let target = if let Some(res) =
                            self.try_dunder(raw.clone(), "__iter__", Vec::new())
                        {
                            vm_try!('op, res)
                        } else {
                            raw
                        };
                        let is_lazy = matches!(
                            &target,
                            Value::Struct { name, .. }
                                if self.prog.method_id(name, "__lm_step").is_some()
                                    || self.prog.method_id(name, "__next__").is_some()
                        );
                        if !is_lazy {
                            break 'op Err("for-loop target is not iterable".into());
                        }
                        Value::store(&mut regs[*vec_reg as usize], target);
                        Value::store(&mut regs[*idx_reg as usize], Value::Int(0));
                        Ok(None)
                    } else {
                        let items: Result<Vec<Value>, String> = match &raw {
                            Value::List(items) => Ok(items.borrow().clone()),
                            Value::Map(m) => Ok(m.borrow().keys()),
                            Value::Str(s) => Ok(s
                                .chars()
                                .map(|c| Value::Str(Rc::new(c.to_string())))
                                .collect()),
                            _ => Err("for-loop target is not iterable".into()),
                        };
                        match items {
                            Ok(v) => {
                                Value::store(&mut regs[*vec_reg as usize], Value::new_list(v));
                                Value::store(&mut regs[*idx_reg as usize], Value::Int(0));
                                Ok(None)
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
                Op::IterNext {
                    vec_reg,
                    idx_reg,
                    var_reg,
                    jump_end,
                } => {
                    if let Value::Struct { name, .. } = &regs[*vec_reg as usize] {
                        let it = regs[*vec_reg as usize].clone();
                        let sname = name.clone();
                        if self.prog.method_id(&sname, "__lm_step").is_some() {
                            let res = vm_try!('op, self.try_dunder(it.clone(), "__lm_step", Vec::new()).unwrap());
                            if !vm_try!('op, self.value_truthy(&res)) {
                                pc = *jump_end;
                            } else {
                                let v = match &it {
                                    Value::Struct { fields, .. } => fields
                                        .borrow()
                                        .iter()
                                        .find(|(k, _)| &**k == "__val")
                                        .map(|(_, v)| v.clone())
                                        .unwrap_or(Value::Nil),
                                    _ => unreachable!(),
                                };
                                Value::store(&mut regs[*var_reg as usize], v);
                                init[*var_reg as usize] = true;
                            }
                            Ok(None)
                        } else if self.prog.method_id(&sname, "__next__").is_some() {
                            let v = vm_try!('op, self.try_dunder(it, "__next__", Vec::new()).unwrap());
                            if matches!(v, Value::Nil) {
                                pc = *jump_end;
                            } else {
                                Value::store(&mut regs[*var_reg as usize], v);
                                init[*var_reg as usize] = true;
                            }
                            Ok(None)
                        } else {
                            Err("for-loop target is not iterable".into())
                        }
                    } else {
                        let idx = match regs[*idx_reg as usize] {
                            Value::Int(n) => n as usize,
                            _ => unreachable!(),
                        };
                        let next_item = match &regs[*vec_reg as usize] {
                            Value::List(v) => v.borrow().get(idx).cloned(),
                            _ => None,
                        };
                        if let Some(item) = next_item {
                            Value::store(&mut regs[*var_reg as usize], item);
                            init[*var_reg as usize] = true;
                            Value::store(&mut regs[*idx_reg as usize], Value::Int((idx + 1) as i64));
                        } else {
                            pc = *jump_end;
                        }
                        Ok(None)
                    }
                }
                Op::BuildList { dst, start, len } => {
                    let s = *start as usize;
                    let n = *len as usize;
                    let vec = regs[s..s + n].to_vec();
                    Value::store(&mut regs[*dst as usize], Value::new_list(vec));
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::ListPush { list_reg, val_reg } => {
                    let v = regs[*val_reg as usize].clone();
                    if let Value::List(items) = &regs[*list_reg as usize] {
                        items.borrow_mut().push(v);
                    }
                    Ok(None)
                }
                Op::BuildMap { dst, start, pairs } => {
                    let s = *start as usize;
                    let n = *pairs as usize;
                    let map = lumen_map(Vec::new());
                    for i in 0..n {
                        vm_try!('op, self.map_set(&map, regs[s + i * 2].clone(), regs[s + i * 2 + 1].clone()));
                    }
                    Value::store(&mut regs[*dst as usize], Value::Map(map));
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::BuildRange { dst, lo, hi } => {
                    match (&regs[*lo as usize], &regs[*hi as usize]) {
                        (Value::Int(a), Value::Int(b)) => {
                            let (a, b) = (*a, *b);
                            if let Err(e) = check_range_size(a, b) {
                                Err(e)
                            } else {
                                let v: Vec<Value> = (a..b).map(Value::Int).collect();
                                Value::store(&mut regs[*dst as usize], Value::new_list(v));
                                init[*dst as usize] = true;
                                Ok(None)
                            }
                        }
                        _ => Err("range bounds must be ints".into()),
                    }
                }
                Op::FormatStr { dst, parts } => {
                    let mut out = String::with_capacity(32);
                    for p in parts.iter() {
                        match p {
                            FPartCompiled::Lit(s) => out.push_str(s),
                            // Strings and scalars print as their Display text
                            // (format_val's top-level rule); write them in
                            // place instead of building a String per part.
                            FPartCompiled::Reg(r) => match &regs[*r as usize] {
                                Value::Str(s) => out.push_str(s),
                                v if v.is_scalar() => {
                                    use std::fmt::Write;
                                    let _ = write!(out, "{v}");
                                }
                                v => {
                                    let v = v.clone();
                                    out.push_str(&vm_try!('op, self.format_val(&v, true, 0)));
                                }
                            },
                        }
                    }
                    Value::store(&mut regs[*dst as usize], Value::Str(Rc::new(out)));
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::GetIndex { dst, obj, idx } => {
                    // A list element, the common case, needs no copy of the
                    // list and no overload check.
                    if let (Value::List(items), Value::Int(i)) =
                        (&regs[*obj as usize], &regs[*idx as usize])
                    {
                        let hit = items.borrow().get(*i as usize).cloned();
                        if let Some(v) = hit {
                            Value::store(&mut regs[*dst as usize], v);
                            init[*dst as usize] = true;
                            continue 'dispatch;
                        }
                    }
                    let o = regs[*obj as usize].clone();
                    let i = regs[*idx as usize].clone();
                    if let Value::Map(ref m) = o {
                        let found = vm_try!('op, self.map_get(m, &i));
                        let hit = vm_try!('op, found.ok_or_else(|| crate::interp::key_not_found(&i)));
                        Value::store(&mut regs[*dst as usize], hit);
                        init[*dst as usize] = true;
                        Ok(None)
                    } else if let Some(res) = self.try_dunder(o.clone(), "__getitem__", vec![i.clone()]) {
                        Value::store(&mut regs[*dst as usize], vm_try!('op, res));
                        init[*dst as usize] = true;
                        Ok(None)
                    } else {
                        match Interp::vm_index(o, i) {
                            Ok(v) => {
                                Value::store(&mut regs[*dst as usize], v);
                                init[*dst as usize] = true;
                                Ok(None)
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
                Op::SetIndex { obj, idx, val } => {
                    if let (Value::List(items), Value::Int(i)) =
                        (&regs[*obj as usize], &regs[*idx as usize])
                    {
                        if let Some(slot) = items.borrow_mut().get_mut(*i as usize) {
                            *slot = regs[*val as usize].clone();
                            continue 'dispatch;
                        }
                    }
                    let o = regs[*obj as usize].clone();
                    let i = regs[*idx as usize].clone();
                    let v = regs[*val as usize].clone();
                    if let Value::Map(ref m) = o {
                        vm_try!('op, self.map_set(m, i, v));
                        Ok(None)
                    } else if let Some(res) =
                        self.try_dunder(o.clone(), "__setitem__", vec![i.clone(), v.clone()])
                    {
                        vm_try!('op, res);
                        Ok(None)
                    } else {
                        Interp::vm_set_index(o, i, v).map(|_| None)
                    }
                }
                Op::Slice { dst, obj, lo, hi } => {
                    let lv = lo.map(|r| regs[r as usize].clone());
                    let hv = hi.map(|r| regs[r as usize].clone());
                    match Interp::vm_slice(regs[*obj as usize].clone(), lv, hv) {
                        Ok(v) => {
                            Value::store(&mut regs[*dst as usize], v);
                            init[*dst as usize] = true;
                            Ok(None)
                        }
                        Err(e) => Err(e),
                    }
                }
                Op::GetField { dst, obj, field } => {
                    let fname = &self.prog.names[*field as usize];
                    let found = match &regs[*obj as usize] {
                        Value::Struct { name, fields } => {
                            let fs = fields.borrow();
                            find_field(&mut self.field_hints, *field, &fs, fname)
                                .map(|i| fs[i].1.clone())
                                .ok_or_else(|| crate::interp::no_field_error(name, &fs, fname))
                        }
                        other => Err(format!("cannot read field '{}' on {}", fname, other)),
                    };
                    match found {
                        Ok(val) => {
                            Value::store(&mut regs[*dst as usize], val);
                            init[*dst as usize] = true;
                            Ok(None)
                        }
                        Err(e) => Err(e),
                    }
                }
                Op::GetFieldLocal {
                    dst,
                    slot,
                    name,
                    field,
                } => {
                    if !init[*slot as usize] {
                        Err(format!("undefined variable: {}", self.prog.names[*name as usize]))
                    } else {
                        let fname = &self.prog.names[*field as usize];
                        let found = match &regs[*slot as usize] {
                            Value::Struct { name, fields } => {
                                let fs = fields.borrow();
                                find_field(&mut self.field_hints, *field, &fs, fname)
                                    .map(|i| fs[i].1.clone())
                                    .ok_or_else(|| crate::interp::no_field_error(name, &fs, fname))
                            }
                            other => Err(format!("cannot read field '{}' on {}", fname, other)),
                        };
                        match found {
                            Ok(val) => {
                                Value::store(&mut regs[*dst as usize], val);
                                init[*dst as usize] = true;
                                Ok(None)
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
                Op::SetFieldLocal {
                    slot,
                    name,
                    field,
                    val,
                } => {
                    if !init[*slot as usize] {
                        Err(format!("undefined variable: {}", self.prog.names[*name as usize]))
                    } else {
                        let fname = &self.prog.names[*field as usize];
                        let new_v = regs[*val as usize].clone();
                        match &regs[*slot as usize] {
                            Value::Struct { name, fields } => {
                                let mut b = fields.borrow_mut();
                                if let Some(i) = find_field(&mut self.field_hints, *field, &b, fname) {
                                    b[i].1 = new_v;
                                    Ok(None)
                                } else {
                                    Err(crate::interp::no_field_error(name, &b, fname))
                                }
                            }
                            other => Err(format!("cannot set field '{}' on {}", fname, other)),
                        }
                    }
                }
                Op::IsCMemory { dst, src } => {
                    let held = crate::cabi::is_c_memory(&regs[*src as usize]);
                    Value::store(&mut regs[*dst as usize], Value::Bool(held));
                    Ok(None)
                }
                Op::CLoad { dst, base, idx, acc } => {
                    // No `?`: an error must stay in the loop to get its line
                    // and reach an enclosing `try`.
                    c_op_addr(regs, *base, idx, acc)
                        // SAFETY: typed C access is Lumen's unsafe memory surface;
                        // the address comes from a pointer the program declared.
                        .and_then(|addr| unsafe { crate::cabi::read_resolved(addr, acc) })
                        .map(|v| {
                            Value::store(&mut regs[*dst as usize], v);
                            None
                        })
                }
                Op::CStore { src, base, idx, acc } => {
                    let v = regs[*src as usize].clone();
                    c_op_addr(regs, *base, idx, acc)
                        // SAFETY: as for `CLoad`.
                        .and_then(|addr| unsafe { crate::cabi::write_resolved(addr, acc, v) })
                        .map(|_| None)
                }
                Op::SetField { obj, field, val } => {
                    let fname = &self.prog.names[*field as usize];
                    let new_v = regs[*val as usize].clone();
                    match &regs[*obj as usize] {
                        Value::Struct { name, fields } => {
                            let mut b = fields.borrow_mut();
                            if let Some(i) = find_field(&mut self.field_hints, *field, &b, fname) {
                                b[i].1 = new_v;
                                Ok(None)
                            } else {
                                Err(crate::interp::no_field_error(name, &b, fname))
                            }
                        }
                        other => Err(format!("cannot set field '{}' on {}", fname, other)),
                    }
                }
                Op::CallDirect {
                    dst,
                    fn_id,
                    arg_start,
                    argc,
                } => {
                    let s = *arg_start as usize;
                    let n = *argc as usize;
                    match self.call_fn_parts(*fn_id as usize, &[], &regs[s..s + n]) {
                        Ok(v) => {
                            Value::store(&mut regs[*dst as usize], v);
                            init[*dst as usize] = true;
                            Ok(None)
                        }
                        Err(e) => Err(e),
                    }
                }
                Op::CallExtern {
                    dst,
                    extern_id,
                    arg_start,
                    argc,
                } => {
                    let start = *arg_start as usize;
                    let count = *argc as usize;
                    let args = regs[start..start + count].to_vec();
                    let decl = self.prog.externs[*extern_id as usize].clone();
                    let cabi = self.prog.cabi.clone();
                    #[cfg(any(windows, unix))]
                    let result = crate::ffi::call_dll_with_abi_and_cabi(
                        &cabi,
                        &decl.abi,
                        &(decl.library.clone(), decl.function.clone()),
                        &args,
                    );
                    #[cfg(not(any(windows, unix)))]
                    let result: Result<Value, String> = Err("FFI is not supported on this platform".into());
                    match result {
                        Ok(value) => {
                            Value::store(&mut regs[*dst as usize], value);
                            init[*dst as usize] = true;
                            Ok(None)
                        }
                        Err(error) => Err(error),
                    }
                }
                Op::TailCallDirect {
                    fn_id,
                    arg_start,
                    argc,
                } => {
                    let s = *arg_start as usize;
                    let n = *argc as usize;
                    debug_assert_eq!(chunk.param_count, n);
                    let _ = fn_id;
                    for i in 0..n {
                        let v__ = regs[s + i].clone();
                        Value::store(&mut regs[i], v__);
                        init[i] = true;
                    }
                    init[n..].fill(false);
                    handlers.clear();
                    cleanups.clear();
                    crate::cycles::safepoint();
                    pc = 0;
                    continue 'dispatch;
                }
                Op::CallValue {
                    dst,
                    callee,
                    arg_start,
                    argc,
                } => {
                    let s = *arg_start as usize;
                    let n = *argc as usize;
                    let cv = regs[*callee as usize].clone();
                    let res = match cv {
                        Value::Func(def, cap) => self.call_func_slice(&def, &cap, &regs[s..s + n]),
                        other => {
                            let args = regs[s..s + n].to_vec();
                            if let Some(res) = self.try_dunder(other.clone(), "__call__", args) {
                                res
                            } else {
                                Err(format!("cannot call value: {}", other))
                            }
                        }
                    };
                    match res {
                        Ok(v) => {
                            Value::store(&mut regs[*dst as usize], v);
                            init[*dst as usize] = true;
                            Ok(None)
                        }
                        Err(e) => Err(e),
                    }
                }
                Op::CallBuiltin {
                    dst,
                    name,
                    arg_start,
                    argc,
                } => {
                    let bname = self.prog.names[*name as usize].clone();
                    let s = *arg_start as usize;
                    let n = *argc as usize;
                    let args = regs[s..s + n].to_vec();
                    if bname == "print" {
                        let mut parts = Vec::with_capacity(args.len());
                        for v in &args {
                            parts.push(vm_try!('op, self.format_val(v, true, 0)));
                        }
                        println!("{}", parts.join(" "));
                        Value::store(&mut regs[*dst as usize], Value::Nil);
                        init[*dst as usize] = true;
                        Ok(None)
                    } else if bname == "str" {
                        let v = args.first().cloned().unwrap_or(Value::Nil);
                        let s = vm_try!('op, self.format_val(&v, true, 0));
                        Value::store(&mut regs[*dst as usize], Value::Str(Rc::new(s)));
                        init[*dst as usize] = true;
                        Ok(None)
                    } else if bname == "len"
                        && matches!(args.first(), Some(Value::Struct { .. }))
                    {
                        let recv = args[0].clone();
                        if let Some(res) = self.try_dunder(recv, "__len__", Vec::new()) {
                            match vm_try!('op, res) {
                                Value::Int(lv) => {
                                    Value::store(&mut regs[*dst as usize], Value::Int(lv));
                                    init[*dst as usize] = true;
                                    Ok(None)
                                }
                                _ => Err("__len__ must return int".into()),
                            }
                        } else {
                            Err("len(): invalid arguments".into())
                        }
                    } else if bname == "likely" || bname == "unlikely" {
                        let first = args.first().ok_or_else(|| format!("{}(): invalid arguments", bname));
                        let v = vm_try!('op, first).clone();
                        let truth = vm_try!('op, self.value_truthy(&v));
                        Value::store(&mut regs[*dst as usize], Value::Bool(truth));
                        init[*dst as usize] = true;
                        Ok(None)
                    } else if bname == "assert" {
                        let ok = match args.first() {
                            Some(v) => {
                                let cv = v.clone();
                                vm_try!('op, self.value_truthy(&cv))
                            }
                            None => false,
                        };
                        if !ok {
                            break 'op Err("assertion failed".into());
                        }
                        Value::store(&mut regs[*dst as usize], Value::Nil);
                        init[*dst as usize] = true;
                        Ok(None)
                    } else {
                        match Interp::vm_builtin(&bname, &args) {
                            Ok(Some(v)) => {
                                Value::store(&mut regs[*dst as usize], v);
                                init[*dst as usize] = true;
                                Ok(None)
                            }
                            Ok(None) => Err(format!("{}(): invalid arguments", bname)),
                            Err(e) => Err(e),
                        }
                    }
                }
                Op::CallNamedStruct {
                    dst,
                    struct_id,
                    fields,
                } => {
                    let sd = &self.prog.structs[*struct_id as usize];
                    let mut provided: Vec<(String, Value)> = Vec::with_capacity(fields.len());
                    let mut err = None;
                    for (fid, reg) in fields.iter() {
                        let fname = &self.prog.names[*fid as usize];
                        if !sd.fields.iter().any(|f| f.name == *fname) {
                            err = Some(format!("no field '{}' on struct '{}'", fname, sd.name));
                            break;
                        }
                        if provided.iter().any(|(k, _)| k == fname) {
                            err = Some(format!(
                                "duplicate field '{}' on struct '{}'",
                                fname, sd.name
                            ));
                            break;
                        }
                        provided.push((fname.clone(), regs[*reg as usize].clone()));
                    }
                    if let Some(e) = err {
                        Err(e)
                    } else {
                        let (sname, names, track) = &self.struct_meta[*struct_id as usize];
                        let mut fvec = Vec::with_capacity(names.len());
                        for f in names.iter() {
                            let v = provided
                                .iter()
                                .find(|(k, _)| k.as_str() == &**f)
                                .map(|(_, v)| v.clone())
                                .unwrap_or(Value::Nil);
                            fvec.push((f.clone(), v));
                        }
                        Value::store(&mut regs[*dst as usize], Value::new_struct(sname.clone(), fvec, *track));
                        init[*dst as usize] = true;
                        Ok(None)
                    }
                }
                Op::NewStructPositional {
                    dst,
                    struct_id,
                    arg_start,
                    argc,
                } => {
                    let sd = &self.prog.structs[*struct_id as usize];
                    let s = *arg_start as usize;
                    let n = *argc as usize;
                    if n > sd.fields.len() {
                        Err(format!(
                            "too many fields for '{}': expected at most {}, got {}",
                            sd.name,
                            sd.fields.len(),
                            n
                        ))
                    } else {
                        let (sname, names, track) = &self.struct_meta[*struct_id as usize];
                        let mut fvec = Vec::with_capacity(names.len());
                        for (i, f) in names.iter().enumerate() {
                            let val = if i < n {
                                regs[s + i].clone()
                            } else {
                                Value::Nil
                            };
                            fvec.push((f.clone(), val));
                        }
                        Value::store(&mut regs[*dst as usize], Value::new_struct(sname.clone(), fvec, *track));
                        init[*dst as usize] = true;
                        Ok(None)
                    }
                }
                Op::MakeClosure {
                    dst,
                    fn_id,
                    cap_start,
                    cap_count,
                } => {
                    let s = *cap_start as usize;
                    let n = *cap_count as usize;
                    let caps = regs[s..s + n].to_vec();
                    let fdef = Rc::clone(&self.prog.fn_defs[*fn_id as usize]);
                    Value::store(&mut regs[*dst as usize], Value::new_func(fdef, caps));
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::CallModuleOrMethod {
                    dst,
                    obj,
                    module_name,
                    global_slot,
                    local_slot,
                    method,
                    arg_start,
                    argc,
                    may_be_module,
                } => 'call: {
                    let s = *arg_start as usize;
                    let n = *argc as usize;
                    // Fast path: a user method on a struct receiver with all
                    // arguments supplied. Skips the name clone, the builtin
                    // collection checks and the two string-keyed lookups.
                    if let (Some(or), None, None) = (obj, local_slot, global_slot) {
                        if let Value::Struct { name, .. } = &regs[*or as usize] {
                            let fid = match self.method_hints.get(*method as usize) {
                                Some(Some((ty, f))) if Rc::ptr_eq(ty, name) => *f,
                                _ => self.find_method(name, *method),
                            };
                            if let Some(fid) = fid {
                                let fid = fid as usize;
                                if self.prog.chunks[fid].param_count == n + 1 {
                                    let recv = std::slice::from_ref(&regs[*or as usize]);
                                    break 'call match self.call_fn_parts(fid, recv, &regs[s..s + n]) {
                                        Ok(v) => {
                                            Value::store(&mut regs[*dst as usize], v);
                                            init[*dst as usize] = true;
                                            Ok(None)
                                        }
                                        Err(e) => Err(e),
                                    };
                                }
                            }
                        }
                    }
                    // Fast path: a builtin module function (`math.sqrt(x)`)
                    // with no receiver that could shadow the module name.
                    if let (None, None, None, true) = (obj, local_slot, global_slot, *may_be_module) {
                        let key = (*module_name, *method);
                        let spec = match self.module_fn_cache.get(&key) {
                            Some(f) => *f,
                            None => {
                                let m = &self.prog.names[*module_name as usize];
                                let f = if m == "parallel" {
                                    None
                                } else {
                                    crate::builtins::lookup(m, &self.prog.names[*method as usize])
                                };
                                self.module_fn_cache.insert(key, f);
                                f
                            }
                        };
                        if let Some(spec) = spec {
                            let module_name = &self.prog.names[*module_name as usize];
                            let method_name = &self.prog.names[*method as usize];
                            if crate::builtins::accepts_arity(module_name, method_name, spec.arity, n) {
                                let v = vm_try!('op, (spec.eval)(&regs[s..s + n]));
                                Value::store(&mut regs[*dst as usize], v);
                                init[*dst as usize] = true;
                                break 'call Ok(None);
                            } else if module_name.as_str() == "cffi" && method_name.as_str() == "callback" {
                                return Err(format!("{}.{}: arity mismatch: expected 1 or 2, got {}", module_name, method_name, n));
                            }
                        }
                    }
                    let mname = self.prog.names[*method as usize].clone();
                    let args = regs[s..s + n].to_vec();

                    let shadowed_recv = if let Some(ls) = local_slot {
                        if init[*ls as usize] {
                            Some(regs[*ls as usize].clone())
                        } else {
                            None
                        }
                    } else if let Some(gs) = global_slot {
                        self.globals.borrow().get(*gs as usize).cloned().flatten()
                    } else {
                        obj.as_ref().map(|or| regs[*or as usize].clone())
                    };

                    let res = if let Some(recv) = shadowed_recv {
                        self.dispatch_receiver_method(recv, &mname, args)
                    } else if *may_be_module {
                        let mod_str = self.prog.names[*module_name as usize].clone();
                        self.dispatch_module_fn(&mod_str, &mname, args)
                    } else {
                        Err("undefined receiver".into())
                    };
                    match res {
                        Ok(v) => {
                            Value::store(&mut regs[*dst as usize], v);
                            init[*dst as usize] = true;
                            Ok(None)
                        }
                        Err(e) => Err(e),
                    }
                }
                Op::PushHandler {
                    catch_reg,
                    catch_pc,
                    cleanup,
                } => {
                    handlers.push((*catch_reg, *catch_pc, *cleanup));
                    Ok(None)
                }
                Op::PopHandler => {
                    handlers.pop();
                    Ok(None)
                }
                Op::Raise(r) => {
                    let v = regs[*r as usize].clone();
                    let msg = vm_try!('op, self.format_val(&v, true, 0));
                    Err(msg)
                }
                Op::Reraise(r) => {
                    let Value::Str(msg) = regs[*r as usize].clone() else {
                        break 'op Err("internal: cleanup without an error".into());
                    };
                    // A cleanup that raised an error of its own never got
                    // here; what it left lies above this error.
                    if let Some(i) = cleanups.iter().rposition(|c| Rc::ptr_eq(&c.msg, &msg)) {
                        let caught = cleanups.swap_remove(i);
                        cleanups.truncate(i);
                        self.current_line = caught.line;
                        self.error_line = caught.line;
                        self.error_trace = caught.trace;
                        reraised = true;
                    }
                    Err(msg.to_string())
                }
                Op::Return(r) => Ok(Some(regs[*r as usize].clone())),
            }
            };

            match step_res {
                Ok(Some(ret_val)) => return Ok(ret_val),
                Ok(None) => {}
                Err(err_msg) => {
                    // The innermost frame names the line: callers see a
                    // trace already recorded and leave it alone.
                    if reraised {
                        // Line and trace are those of the first raise.
                    } else if self.error_trace.is_empty() {
                        self.current_line = chunk.line_at(pc - 1).unwrap_or(0);
                    } else if self.error_line == 0 {
                        // The callee had no line of its own (a lifted lambda,
                        // say): report the call site.
                        if let Some(l) = chunk.line_at(pc - 1) {
                            self.error_line = l;
                        }
                    }
                    if let Some((catch_reg, catch_pc, cleanup)) = handlers.pop() {
                        let mut trace = std::mem::take(&mut self.error_trace);
                        let line = std::mem::take(&mut self.error_line);
                        let msg = Rc::new(err_msg);
                        if cleanup {
                            // Raised in this frame: no callee recorded it.
                            let here = trace.is_empty();
                            if here {
                                let names = self.call_stack.iter().rev();
                                trace = names.map(|n| crate::srcmap::display_fn_name(n)).collect();
                            }
                            // Cleanups that raise errors of their own in a
                            // loop leave entries behind; keep the newest.
                            if cleanups.len() >= 64 {
                                cleanups.remove(0);
                            }
                            cleanups.push(CaughtError {
                                msg: msg.clone(),
                                line: if here { self.current_line } else { line },
                                trace,
                            });
                        }
                        Value::store(&mut regs[catch_reg as usize], Value::Str(msg));
                        init[catch_reg as usize] = true;
                        pc = catch_pc;
                    } else {
                        return Err(err_msg);
                    }
                }
            }
        }
    }

    fn dispatch_module_fn(
        &mut self,
        mod_name: &str,
        fn_name: &str,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        if mod_name == "parallel" && fn_name == "for_range" {
            if args.len() != 4 {
                return Err(format!(
                    "parallel.for_range: arity mismatch: expected 4, got {}",
                    args.len()
                ));
            }
            let lo = match args[0] {
                Value::Int(n) => n,
                _ => return Err("parallel.for_range: lo must be int".into()),
            };
            let hi = match args[1] {
                Value::Int(n) => n,
                _ => return Err("parallel.for_range: hi must be int".into()),
            };
            if hi > lo {
                match &args[2] {
                    Value::Func(def, cap) => {
                        let expected = def.params.len().saturating_sub(cap.len());
                        let call_args = if expected == 3 {
                            vec![Value::Int(lo), Value::Int(hi), args[3].clone()]
                        } else {
                            vec![Value::Int(lo), Value::Int(hi)]
                        };
                        self.call_func_value(def, cap, call_args)?;
                    }
                    other => {
                        return Err(format!(
                            "parallel.for_range: callback must be a function, got {}",
                            other
                        ))
                    }
                }
            }
            return Ok(Value::Nil);
        }

        let spec = crate::builtins::lookup(mod_name, fn_name)
            .ok_or_else(|| crate::builtins::unknown_module_fn(mod_name, fn_name))?;
        if !crate::builtins::accepts_arity(mod_name, fn_name, spec.arity, args.len()) {
            return Err(format!(
                "{}.{}: expected {} args, got {}",
                mod_name,
                fn_name,
                spec.arity,
                args.len()
            ));
        }
        (spec.eval)(&args)
    }

    /// The function id of method `method` (a name id) on struct type `name`.
    #[inline(never)]
    fn find_method(&mut self, name: &Rc<str>, method: u32) -> Option<u32> {
        let key = (Rc::as_ptr(name) as *const u8 as usize, method);
        let fid = match self.method_cache.get(&key) {
            Some((_, f)) => *f,
            None => {
                let f = self.prog.method_id(name, &self.prog.names[method as usize]);
                self.method_cache.insert(key, (name.clone(), f));
                f
            }
        };
        if self.method_hints.len() <= method as usize {
            self.method_hints.resize(method as usize + 1, None);
        }
        self.method_hints[method as usize] = Some((name.clone(), fid));
        fid
    }

    fn try_dunder(
        &mut self,
        recv: Value,
        method: &str,
        args: Vec<Value>,
    ) -> Option<Result<Value, String>> {
        let sname = match &recv {
            Value::Struct { name, .. } => name.clone(),
            _ => return None,
        };
        let fid = self.prog.method_id(&sname, method)?;
        let mut full_args = Vec::with_capacity(1 + args.len());
        full_args.push(recv);
        full_args.extend(args);
        Some(self.call_fn_id(fid as usize, full_args))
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

    fn try_binary_dunder(
        &mut self,
        op: BinOp,
        l: &Value,
        r: &Value,
    ) -> Option<Result<Value, String>> {
        match op {
            BinOp::Add => self.try_dunder(l.clone(), "__add__", vec![r.clone()]),
            BinOp::Sub => self.try_dunder(l.clone(), "__sub__", vec![r.clone()]),
            BinOp::Mul => self.try_dunder(l.clone(), "__mul__", vec![r.clone()]),
            BinOp::Div => self.try_dunder(l.clone(), "__div__", vec![r.clone()]),
            BinOp::FloorDiv => self.try_dunder(l.clone(), "__floordiv__", vec![r.clone()]),
            BinOp::Mod => self.try_dunder(l.clone(), "__mod__", vec![r.clone()]),
            BinOp::Pow => self.try_dunder(l.clone(), "__pow__", vec![r.clone()]),
            BinOp::MatMul => self.try_dunder(l.clone(), "__matmul__", vec![r.clone()]),
            BinOp::BitAnd => self.try_dunder(l.clone(), "__bitand__", vec![r.clone()]),
            BinOp::BitOr => self.try_dunder(l.clone(), "__bitor__", vec![r.clone()]),
            BinOp::BitXor => self.try_dunder(l.clone(), "__bitxor__", vec![r.clone()]),
            BinOp::Shl => self.try_dunder(l.clone(), "__shl__", vec![r.clone()]),
            BinOp::Shr => self.try_dunder(l.clone(), "__shr__", vec![r.clone()]),
            BinOp::Eq => self.try_dunder(l.clone(), "__eq__", vec![r.clone()]).map(|res| {
                let rv = res?;
                Ok(Value::Bool(self.value_truthy(&rv)?))
            }),
            BinOp::Ne => {
                if let Some(res) = self.try_dunder(l.clone(), "__ne__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.try_dunder(l.clone(), "__eq__", vec![r.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(!self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::Lt => self.try_dunder(l.clone(), "__lt__", vec![r.clone()]).map(|res| {
                let rv = res?;
                Ok(Value::Bool(self.value_truthy(&rv)?))
            }),
            BinOp::Gt => {
                if let Some(res) = self.try_dunder(l.clone(), "__gt__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.try_dunder(r.clone(), "__lt__", vec![l.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::Le => {
                if let Some(res) = self.try_dunder(l.clone(), "__le__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.try_dunder(r.clone(), "__lt__", vec![l.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(!self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::Ge => {
                if let Some(res) = self.try_dunder(l.clone(), "__ge__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.try_dunder(l.clone(), "__lt__", vec![r.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(!self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::In => self
                .try_dunder(r.clone(), "__contains__", vec![l.clone()])
                .map(|res| {
                    let rv = res?;
                    Ok(Value::Bool(self.value_truthy(&rv)?))
                }),
            BinOp::NotIn => self
                .try_dunder(r.clone(), "__contains__", vec![l.clone()])
                .map(|res| {
                    let rv = res?;
                    Ok(Value::Bool(!self.value_truthy(&rv)?))
                }),
            _ => None,
        }
    }

    fn format_val(&mut self, v: &Value, top: bool, depth: u32) -> Result<String, String> {
        if depth >= Value::REPR_DEPTH_LIMIT {
            return Ok("...".to_string());
        }
        match v {
            Value::Str(s) => {
                if top {
                    Ok(s.as_ref().clone())
                } else {
                    Ok(format!("\"{}\"", s))
                }
            }
            Value::List(items) => {
                let snap = items.borrow().clone();
                let mut parts = Vec::with_capacity(snap.len());
                for item in &snap {
                    parts.push(self.format_val(item, false, depth + 1)?);
                }
                Ok(format!("[{}]", parts.join(", ")))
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
                    parts.push(format!("{ks}: {vs}"));
                }
                Ok(format!("{{{}}}", parts.join(", ")))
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
                    parts.push(format!("{k}: {vs}"));
                }
                Ok(format!("{name}({})", parts.join(", ")))
            }
            other => Ok(format!("{}", other)),
        }
    }

    fn dispatch_receiver_method(
        &mut self,
        recv: Value,
        mname: &str,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        if let Value::List(ref items) = recv {
            let call_cb = |vm: &mut Self, cb: &Value, cb_args: Vec<Value>| -> Result<Value, String> {
                match cb {
                    Value::Func(d, c) => vm.call_func_value(d, c, cb_args),
                    Value::Struct { .. } => vm
                        .try_dunder(cb.clone(), "__call__", cb_args)
                        .ok_or_else(|| format!("list.{}: callback must be fn, got {}", mname, cb))?,
                    other => Err(format!("list.{}: callback must be fn, got {}", mname, other)),
                }
            };
            if matches!(
                mname,
                "map" | "filter" | "flat_map" | "any" | "all" | "sort_by" | "group_by"
            ) {
                if args.len() != 1 {
                    return Err(format!(
                        "list.{}: expected 1 arg, got {}",
                        mname,
                        args.len()
                    ));
                }
                let cb = args[0].clone();
                let snapshot = items.borrow().clone();
                match mname {
                    "map" | "filter" => {
                        let mut out = Vec::with_capacity(snapshot.len());
                        for item in snapshot {
                            let res = call_cb(self, &cb, vec![item.clone()])?;
                            if mname == "map" {
                                out.push(res);
                            } else if self.value_truthy(&res)? {
                                out.push(item);
                            }
                        }
                        return Ok(Value::new_list(out));
                    }
                    "flat_map" => {
                        let mut out = Vec::new();
                        for item in snapshot {
                            let res = call_cb(self, &cb, vec![item])?;
                            match res {
                                Value::List(sub) => out.extend(sub.borrow().iter().cloned()),
                                other => out.push(other),
                            }
                        }
                        return Ok(Value::new_list(out));
                    }
                    "any" => {
                        for item in snapshot {
                            let res = call_cb(self, &cb, vec![item])?;
                            if self.value_truthy(&res)? {
                                return Ok(Value::Bool(true));
                            }
                        }
                        return Ok(Value::Bool(false));
                    }
                    "all" => {
                        for item in snapshot {
                            let res = call_cb(self, &cb, vec![item])?;
                            if !self.value_truthy(&res)? {
                                return Ok(Value::Bool(false));
                            }
                        }
                        return Ok(Value::Bool(true));
                    }
                    "sort_by" => {
                        let mut keyed = Vec::with_capacity(snapshot.len());
                        for item in snapshot {
                            let k = call_cb(self, &cb, vec![item.clone()])?;
                            keyed.push((k, item));
                        }
                        let mut sort_err: Option<String> = None;
                        keyed.sort_by(|(ka, _), (kb, _)| match cmp_values(ka, kb) {
                            Ok(o) => o,
                            Err(e) => {
                                if sort_err.is_none() {
                                    sort_err = Some(e);
                                }
                                std::cmp::Ordering::Equal
                            }
                        });
                        if let Some(e) = sort_err {
                            return Err(e);
                        }
                        *items.borrow_mut() = keyed.into_iter().map(|(_, v)| v).collect();
                        return Ok(Value::Nil);
                    }
                    "group_by" => {
                        let mut map = LumenMap::default();
                        for item in snapshot {
                            let k = call_cb(self, &cb, vec![item.clone()])?;
                            if let Some(Value::List(grp)) = map.get(&k) {
                                grp.borrow_mut().push(item);
                            } else {
                                map.set(k, Value::new_list(vec![item]));
                            }
                        }
                        return Ok(Value::new_map(map));
                    }
                    _ => unreachable!(),
                }
            }
            if mname == "reduce" {
                if args.len() != 2 {
                    return Err(format!("list.reduce: expected 2 args, got {}", args.len()));
                }
                let mut acc = args[0].clone();
                let cb = args[1].clone();
                let snapshot = items.borrow().clone();
                for item in snapshot {
                    acc = call_cb(self, &cb, vec![acc, item])?;
                }
                return Ok(acc);
            }
        }

        if let Value::Map(ref entries) = recv {
            if matches!(mname, "has" | "contains" | "get" | "remove") {
                if let Some(key) = args.first() {
                    match mname {
                        "has" | "contains" => {
                            return Ok(Value::Bool(self.map_has(entries, key)?));
                        }
                        "get" => {
                            let hit = self.map_get(entries, key)?;
                            return Ok(hit.unwrap_or_else(|| {
                                args.get(1).cloned().unwrap_or(Value::Nil)
                            }));
                        }
                        "remove" => {
                            let removed = self.map_remove(entries, key)?;
                            return Ok(removed.unwrap_or(Value::Nil));
                        }
                        _ => {}
                    }
                }
            }
        }

        if let Some(v) = Interp::vm_collection_method(&recv, mname, &args)? {
            return Ok(v);
        }

        if let Value::Struct { ref name, .. } = recv {
            if let Some(fid) = self.prog.method_id(name, mname) {
                let mdef = self.prog.fn_defs[fid as usize].clone();
                let mut full_args = Vec::with_capacity(1 + args.len());
                full_args.push(recv);
                full_args.extend(args);
                if full_args.len() < mdef.params.len() {
                    for p in &mdef.params[full_args.len()..] {
                        if let Some(d) = &p.default {
                            let mut tmp_env = HashMap::new();
                            full_args.push(self.helper_interp.eval(d, &mut tmp_env)?);
                        } else {
                            break;
                        }
                    }
                }
                return self.call_fn_id(fid as usize, full_args);
            }
            let mut msg = format!("no method '{}' on struct '{}'", mname, name);
            let known = self.prog.methods.get(&**name);
            if let Some(hint) = known.and_then(|m| {
                crate::interp::closest_name(mname, m.keys().map(|k| k.as_str()))
            }) {
                msg.push_str(&format!("; did you mean '{}'?", hint));
            }
            return Err(msg);
        }

        let _ = (values_eq, num_of, cmp_values, LumenMap::default);
        let kind = match &recv {
            Value::List(_) => "list",
            Value::Map(_) => "map",
            Value::Str(_) => "str",
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Bool(_) => "bool",
            Value::Nil => "nil",
            Value::Func(..) => "function",
            Value::CBuf(_) => "byte buffer",
            Value::Struct { .. } => "struct",
        };
        match crate::interp::builtin_method_hint(&recv, mname) {
            Some(h) => Err(format!("no method '{}' on {}; did you mean '{}'?", mname, kind, h)),
            None => Err(format!("no method '{}' on {}", mname, kind)),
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
        let cp = compile_program(&prog).expect("vm compile");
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
        let compiled = compile_program(&ast).unwrap();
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
