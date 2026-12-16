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
use std::rc::Rc;

const VM_CALL_DEPTH_LIMIT: usize = 1000;

#[derive(Clone, Debug)]
enum Op {
    Line(u32),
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
    Cast { dst: u16, src: u16, ty: Type },

    BinOp { dst: u16, op: BinOp, lhs: u16, rhs: u16 },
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
    FormatStr { dst: u16, parts: Vec<FPartCompiled> },

    GetIndex { dst: u16, obj: u16, idx: u16 },
    SetIndex { obj: u16, idx: u16, val: u16 },
    Slice { dst: u16, obj: u16, lo: Option<u16>, hi: Option<u16> },

    GetField { dst: u16, obj: u16, field: u32 },
    SetField { obj: u16, field: u32, val: u16 },

    CallDirect { dst: u16, fn_id: u32, arg_start: u16, argc: u16 },
    TailCallDirect { fn_id: u32, arg_start: u16, argc: u16 },
    CallValue { dst: u16, callee: u16, arg_start: u16, argc: u16 },
    CallBuiltin { dst: u16, name: u32, arg_start: u16, argc: u16 },
    CallNamedStruct { dst: u16, struct_id: u32, fields: Vec<(u32, u16)> },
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

    PushHandler { catch_reg: u16, catch_pc: usize },
    PopHandler,
    Raise(u16),
    Return(u16),
}

#[derive(Clone, Debug)]
enum FPartCompiled {
    Lit(String),
    Reg(u16),
}

#[derive(Clone, Debug)]
struct Chunk {
    ops: Vec<Op>,
    num_regs: usize,
    param_count: usize,
    name: String,
}

#[derive(Clone, Copy)]
struct LoopCtx {
    continue_pc: Option<usize>,
    try_depth: usize,
}

struct CompiledProgram {
    consts: Vec<Value>,
    names: Vec<String>,
    fn_defs: Vec<Rc<FnDef>>,
    fn_ids: HashMap<String, u32>,
    chunks: Vec<Rc<Chunk>>,
    structs: Vec<Rc<StructDef>>,
    methods: HashMap<(String, String), u32>,
    global_ids: HashMap<String, u32>,
    top_chunk: Rc<Chunk>,
    call_main: bool,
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
}

struct FnCompiler<'a> {
    shared: SharedTables<'a>,
    ops: Vec<Op>,
    is_top_level: bool,
    self_tail_fn: Option<(u32, usize)>,
    locals: HashMap<String, u16>,
    next_reg: u16,
    max_regs: u16,
    loop_stack: Vec<LoopCtx>,
    break_patches: Vec<usize>,
    continue_patches: Vec<(usize, usize)>, // (op_idx, loop_depth)
    try_depth: usize,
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
        if !is_top_level {
            for p in params {
                locals.insert(p.name.clone(), next_reg);
                next_reg += 1;
            }
        }
        Self {
            shared,
            ops: Vec::new(),
            is_top_level,
            self_tail_fn,
            locals,
            next_reg,
            max_regs: next_reg,
            loop_stack: Vec::new(),
            break_patches: Vec::new(),
            continue_patches: Vec::new(),
            try_depth: 0,
        }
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

    fn current_pc(&self) -> usize {
        self.ops.len()
    }

    fn check_expr_supported(e: &Expr) -> Result<(), String> {
        match e {
            Expr::Deref(_) => Err("unsupported in vm: pointer dereference".into()),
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

    fn compile_stmt(&mut self, stmt: &Stmt) -> Result<(), String> {
        match stmt {
            Stmt::SrcLine(line) => {
                self.emit(Op::Line(*line));
                Ok(())
            }
            Stmt::Unsafe(stmts) => {
                for s in stmts {
                    self.compile_stmt(s)?;
                }
                Ok(())
            }
            Stmt::Defer(_) | Stmt::ErrDefer(_) | Stmt::Yield(_) => {
                Err("unsupported in vm: unlowered defer/yield".into())
            }
            Stmt::DerefAssign { .. } => Err("unsupported in vm: pointer dereference write".into()),
            Stmt::Let { name, value, .. } => {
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
                    self.emit(Op::StoreLocal { slot, src: r });
                    self.next_reg = saved_top;
                }
                Ok(())
            }
            Stmt::Assign { target, value } => {
                let saved_top = self.next_reg;
                match target {
                    Expr::Ident(name) => {
                        let r = self.compile_expr(value)?;
                        if !self.is_top_level {
                            if let Some(&slot) = self.locals.get(name) {
                                self.emit(Op::StoreLocal { slot, src: r });
                                self.next_reg = saved_top;
                                return Ok(());
                            }
                        }
                        let gid = self.intern_global(name);
                        self.emit(Op::StoreGlobal { global: gid, src: r });
                        self.next_reg = saved_top;
                        Ok(())
                    }
                    Expr::Field { obj, name } => {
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
                        let obj_r = self.compile_expr(obj)?;
                        let idx_r = self.compile_expr(index)?;
                        let val_r = self.compile_expr(value)?;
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
                let cr = self.compile_expr(cond)?;
                let mut next_branch_jump = self.emit(Op::JumpIfFalse {
                    cond: cr,
                    target: 0,
                });
                self.next_reg = saved;
                for s in then {
                    self.compile_stmt(s)?;
                }
                if !elifs.is_empty() || els.is_some() {
                    end_jumps.push(self.emit(Op::Jump(0)));
                }
                let next_target = self.current_pc();
                if let Op::JumpIfFalse { target, .. } = &mut self.ops[next_branch_jump] {
                    *target = next_target;
                }

                for (econd, ebody) in elifs {
                    let saved_e = self.next_reg;
                    let ecr = self.compile_expr(econd)?;
                    next_branch_jump = self.emit(Op::JumpIfFalse {
                        cond: ecr,
                        target: 0,
                    });
                    self.next_reg = saved_e;
                    for s in ebody {
                        self.compile_stmt(s)?;
                    }
                    end_jumps.push(self.emit(Op::Jump(0)));
                    let after = self.current_pc();
                    if let Op::JumpIfFalse { target, .. } = &mut self.ops[next_branch_jump] {
                        *target = after;
                    }
                }
                if let Some(ebody) = els {
                    for s in ebody {
                        self.compile_stmt(s)?;
                    }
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
                let cr = self.compile_expr(cond)?;
                let exit_jump = self.emit(Op::JumpIfFalse {
                    cond: cr,
                    target: 0,
                });
                self.next_reg = saved;

                let break_base = self.break_patches.len();
                let cont_base = self.continue_patches.len();
                self.loop_stack.push(LoopCtx {
                    continue_pc: Some(start_pc),
                    try_depth: self.try_depth,
                });
                for s in body {
                    self.compile_stmt(s)?;
                }
                self.loop_stack.pop();
                self.emit(Op::Jump(start_pc));
                let end_pc = self.current_pc();
                if let Op::JumpIfFalse { target, .. } = &mut self.ops[exit_jump] {
                    *target = end_pc;
                }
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
                });
                self.try_depth += 1;
                for s in body {
                    self.compile_stmt(s)?;
                }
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
                for s in catch_body {
                    self.compile_stmt(s)?;
                }
                let after = self.current_pc();
                if let Op::Jump(t) = &mut self.ops[skip_catch] {
                    *t = after;
                }
                Ok(())
            }
            Stmt::Raise(expr) => {
                let r = self.compile_expr(expr)?;
                self.emit(Op::Raise(r));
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
            for s in body {
                self.compile_stmt(s)?;
            }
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
            for s in body {
                self.compile_stmt(s)?;
            }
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
        for s in body {
            self.compile_stmt(s)?;
        }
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

    fn compile_expr(&mut self, expr: &Expr) -> Result<u16, String> {
        Self::check_expr_supported(expr)?;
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
                    ty: ty.clone(),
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
                    let l = self.compile_expr(lhs)?;
                    let r = self.compile_expr(rhs)?;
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
                    parts: compiled,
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
                    self.emit(Op::Move {
                        dst: start + i as u16,
                        src: r,
                    });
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
                let o = self.compile_expr(obj)?;
                let i = self.compile_expr(index)?;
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
                    fields: fregs,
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
                    self.emit(Op::Move {
                        dst: cap_start + i as u16,
                        src: r,
                    });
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
                    self.emit(Op::Move {
                        dst: arg_start + i as u16,
                        src: r,
                    });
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
                let method = self.intern_name(name);
                let dst = self.alloc_reg();

                if let Expr::Ident(m) = &**obj {
                    let may_be_mod =
                        crate::builtins::lookup(m, name).is_some()
                            || (m == "parallel" && name == "for_range");
                    if may_be_mod {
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
                }

                let obj_r = self.compile_expr(obj)?;
                let module_name = self.intern_name("");
                self.emit(Op::CallModuleOrMethod {
                    dst,
                    obj: Some(obj_r),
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
            num_regs: (self.max_regs as usize).max(param_count).max(1),
            param_count,
            name,
        }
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
    for item in prog {
        if let Item::ExternBlock(_) = item {
            return Err("unsupported in vm: extern C block".into());
        }
    }

    let mut consts = Vec::new();
    let mut names = Vec::new();
    let mut name_map = HashMap::new();
    let mut fn_defs: Vec<Rc<FnDef>> = Vec::new();
    let mut fn_ids: HashMap<String, u32> = HashMap::new();
    let mut struct_list: Vec<StructDef> = Vec::new();
    let mut struct_ids: HashMap<String, u32> = HashMap::new();
    let mut method_defs: Vec<((String, String), Rc<FnDef>)> = Vec::new();
    let mut top_stmts: Vec<Stmt> = Vec::new();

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
            Item::Import(_)
            | Item::Const { .. }
            | Item::Static { .. }
            | Item::Trait(_)
            | Item::Enum(_)
            | Item::TypeAlias { .. } => {}
            Item::Stmt(s) => top_stmts.push(s.clone()),
            Item::ExternBlock(_) => unreachable!(),
        }
    }

    let mut methods: HashMap<(String, String), u32> = HashMap::new();
    for ((sname, mname), mdef) in method_defs {
        let id = fn_defs.len() as u32;
        fn_defs.push(mdef);
        methods.insert((sname, mname), id);
    }

    let mut global_ids: HashMap<String, u32> = HashMap::new();
    let fn_count = fn_defs.len();
    let method_start = fn_count - methods.len();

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
        fn_ids,
        chunks,
        structs,
        methods,
        global_ids,
        top_chunk,
        call_main,
    })
}

pub struct Vm {
    prog: CompiledProgram,
    globals: Vec<Option<Value>>,
    call_depth: usize,
    current_line: u32,
    helper_interp: Interp,
}

pub fn run(prog: &Program) -> Result<(), String> {
    let compiled = compile_program(prog)?;
    let num_globals = compiled.global_ids.len();
    let mut vm = Vm {
        prog: compiled,
        globals: vec![None; num_globals],
        call_depth: 0,
        current_line: 0,
        helper_interp: Interp::new(),
    };
    vm.execute_program()
}

impl Vm {
    pub fn current_line(&self) -> u32 {
        self.current_line
    }

    fn execute_program(&mut self) -> Result<(), String> {
        let top = self.prog.top_chunk.clone();
        self.exec_chunk(&top, Vec::new(), None)?;
        if self.prog.call_main {
            let main_id = self.prog.fn_ids["main"] as usize;
            let chunk = self.prog.chunks[main_id].clone();
            self.call_chunk(&chunk, Vec::new(), None)?;
        }
        Ok(())
    }

    fn call_chunk(
        &mut self,
        chunk: &Chunk,
        args: Vec<Value>,
        tail_fn_id: Option<usize>,
    ) -> Result<Value, String> {
        if self.call_depth >= VM_CALL_DEPTH_LIMIT {
            return Err(format!(
                "recursion depth exceeded {} (in '{}')",
                VM_CALL_DEPTH_LIMIT, chunk.name
            ));
        }
        self.call_depth += 1;
        let res = self.exec_chunk(chunk, args, tail_fn_id);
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
        let expected = def.params.len().saturating_sub(captured.len());
        if args.len() != expected {
            return Err(format!(
                "{}: arity mismatch: expected {}, got {}",
                def.name,
                expected,
                args.len()
            ));
        }
        let fn_id = *self
            .prog
            .fn_ids
            .get(&def.name)
            .ok_or_else(|| format!("undefined function: {}", def.name))? as usize;
        let mut full_args = Vec::with_capacity(captured.len() + args.len());
        full_args.extend_from_slice(captured);
        full_args.extend(args);
        let chunk = self.prog.chunks[fn_id].clone();
        self.call_chunk(&chunk, full_args, None)
    }

    #[inline(never)]
    fn exec_chunk(
        &mut self,
        chunk: &Chunk,
        args: Vec<Value>,
        _tail_fn_id: Option<usize>,
    ) -> Result<Value, String> {
        let mut regs = vec![Value::Nil; chunk.num_regs];
        let mut init = vec![false; chunk.num_regs];
        for (i, v) in args.into_iter().enumerate() {
            regs[i] = v;
            init[i] = true;
        }
        let mut handlers: Vec<(u16, usize)> = Vec::new();
        let mut pc: usize = 0;

        loop {
            let op = match chunk.ops.get(pc) {
                Some(op) => op,
                None => return Ok(Value::Nil),
            };
            pc += 1;

            let step_res: Result<Option<Value>, String> = match op {
                Op::Line(l) => {
                    self.current_line = *l;
                    Ok(None)
                }
                Op::Move { dst, src } => {
                    regs[*dst as usize] = regs[*src as usize].clone();
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::LoadConst { dst, idx } => {
                    regs[*dst as usize] = self.prog.consts[*idx as usize].clone();
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::LoadInt { dst, val } => {
                    regs[*dst as usize] = Value::Int(*val);
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::LoadBool { dst, val } => {
                    regs[*dst as usize] = Value::Bool(*val);
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::LoadNil { dst } => {
                    regs[*dst as usize] = Value::Nil;
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::LoadLocal { dst, slot, name } => {
                    if !init[*slot as usize] {
                        Err(format!("undefined variable: {}", self.prog.names[*name as usize]))
                    } else {
                        regs[*dst as usize] = regs[*slot as usize].clone();
                        init[*dst as usize] = true;
                        Ok(None)
                    }
                }
                Op::StoreLocal { slot, src } => {
                    regs[*slot as usize] = regs[*src as usize].clone();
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
                        if let Some(v) = &self.globals[*gid as usize] {
                            regs[*dst as usize] = v.clone();
                            init[*dst as usize] = true;
                            Ok(None)
                        } else if let Some(fid) = fn_id {
                            regs[*dst as usize] = Value::Func(
                                Rc::clone(&self.prog.fn_defs[*fid as usize]),
                                Rc::new(Vec::new()),
                            );
                            init[*dst as usize] = true;
                            Ok(None)
                        } else {
                            Err(format!(
                                "undefined variable: {}",
                                self.prog.names[*name as usize]
                            ))
                        }
                    } else if let Some(fid) = fn_id {
                        regs[*dst as usize] = Value::Func(
                            Rc::clone(&self.prog.fn_defs[*fid as usize]),
                            Rc::new(Vec::new()),
                        );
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
                    if g >= self.globals.len() {
                        self.globals.resize(g + 1, None);
                    }
                    self.globals[g] = Some(regs[*src as usize].clone());
                    Ok(None)
                }
                Op::Neg { dst, src } => {
                    let v = regs[*src as usize].clone();
                    if let Some(res) = self.try_dunder(v.clone(), "__neg__", Vec::new()) {
                        regs[*dst as usize] = res?;
                        Ok(None)
                    } else {
                        match &v {
                            Value::Int(n) => {
                                regs[*dst as usize] = Value::Int(n.wrapping_neg());
                                Ok(None)
                            }
                            Value::Float(x) => {
                                regs[*dst as usize] = Value::Float(-*x);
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
                            regs[*dst as usize] = Value::Bool(!*b);
                            Ok(None)
                        }
                        Value::Struct { .. } => {
                            let truth = self.value_truthy(&v)?;
                            regs[*dst as usize] = Value::Bool(!truth);
                            Ok(None)
                        }
                        _ => Err("bad operand to unary operator".into()),
                    }
                }
                Op::BitNot { dst, src } => {
                    let v = regs[*src as usize].clone();
                    if let Some(res) = self.try_dunder(v.clone(), "__bitnot__", Vec::new()) {
                        regs[*dst as usize] = res?;
                        Ok(None)
                    } else {
                        match &v {
                            Value::Int(n) => {
                                regs[*dst as usize] = Value::Int(!*n);
                                Ok(None)
                            }
                            _ => Err("bad operand to unary operator".into()),
                        }
                    }
                }
                Op::Cast { dst, src, ty } => {
                    let v = &regs[*src as usize];
                    let out = match (v, ty) {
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
                    regs[*dst as usize] = out;
                    Ok(None)
                }
                Op::BinOp { dst, op, lhs, rhs } => {
                    let lv = &regs[*lhs as usize];
                    let rv = &regs[*rhs as usize];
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
                    if let Some(v) = fast {
                        regs[*dst as usize] = v;
                        Ok(None)
                    } else {
                        let lv = lv.clone();
                        let rv = rv.clone();
                        if let Some(res) = self.try_binary_dunder(*op, &lv, &rv) {
                            regs[*dst as usize] = res?;
                            Ok(None)
                        } else if matches!(*op, BinOp::In | BinOp::NotIn)
                            && matches!(&rv, Value::Map(_))
                        {
                            let Value::Map(ref m) = rv else { unreachable!() };
                            let has = self.map_has(m, &lv)?;
                            regs[*dst as usize] =
                                Value::Bool(if *op == BinOp::In { has } else { !has });
                            Ok(None)
                        } else {
                            match self.helper_interp.binop(*op, lv, rv) {
                                Ok(v) => {
                                    regs[*dst as usize] = v;
                                    Ok(None)
                                }
                                Err(e) => Err(e),
                            }
                        }
                    }
                }
                Op::IsTruthy { dst, src } => {
                    let v = regs[*src as usize].clone();
                    match self.value_truthy(&v) {
                        Ok(b) => {
                            regs[*dst as usize] = Value::Bool(b);
                            Ok(None)
                        }
                        Err(e) => Err(e),
                    }
                }
                Op::Jump(t) => {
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
                            regs[*cur_reg as usize] = Value::Int(lo);
                            regs[*limit_reg as usize] = Value::Int(hi);
                            regs[*var_reg as usize] = Value::Int(lo);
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
                        regs[*cur_reg as usize] = Value::Int(next);
                        regs[*var_reg as usize] = Value::Int(next);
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
                            return Err("range(): step must not be zero".into());
                        }
                        if (st > 0 && lo >= hi) || (st < 0 && lo <= hi) {
                            pc = *jump_end;
                            Ok(None)
                        } else {
                            regs[*cur_reg as usize] = Value::Int(lo);
                            regs[*limit_reg as usize] = Value::Int(hi);
                            regs[*step_reg as usize] = Value::Int(st);
                            regs[*var_reg as usize] = Value::Int(lo);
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
                        regs[*cur_reg as usize] = Value::Int(next);
                        regs[*var_reg as usize] = Value::Int(next);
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
                            res?
                        } else {
                            raw
                        };
                        let is_lazy = matches!(
                            &target,
                            Value::Struct { name, .. }
                                if self.prog.methods.contains_key(&(name.clone(), "__lm_step".into()))
                                    || self.prog.methods.contains_key(&(name.clone(), "__next__".into()))
                        );
                        if !is_lazy {
                            return Err("value is not iterable".into());
                        }
                        regs[*vec_reg as usize] = target;
                        regs[*idx_reg as usize] = Value::Int(0);
                        Ok(None)
                    } else {
                        let items: Result<Vec<Value>, String> = match &raw {
                            Value::List(items) => Ok(items.borrow().clone()),
                            Value::Map(m) => Ok(m.borrow().keys()),
                            Value::Str(s) => Ok(s
                                .chars()
                                .map(|c| Value::Str(Rc::new(c.to_string())))
                                .collect()),
                            _ => Err("value is not iterable".into()),
                        };
                        match items {
                            Ok(v) => {
                                regs[*vec_reg as usize] = Value::List(Rc::new(RefCell::new(v)));
                                regs[*idx_reg as usize] = Value::Int(0);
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
                        if self.prog.methods.contains_key(&(sname.clone(), "__lm_step".into())) {
                            let res = self.try_dunder(it.clone(), "__lm_step", Vec::new()).unwrap()?;
                            if !self.value_truthy(&res)? {
                                pc = *jump_end;
                            } else {
                                let v = match &it {
                                    Value::Struct { fields, .. } => fields
                                        .borrow()
                                        .iter()
                                        .find(|(k, _)| k == "__val")
                                        .map(|(_, v)| v.clone())
                                        .unwrap_or(Value::Nil),
                                    _ => unreachable!(),
                                };
                                regs[*var_reg as usize] = v;
                                init[*var_reg as usize] = true;
                            }
                            Ok(None)
                        } else if self.prog.methods.contains_key(&(sname, "__next__".into())) {
                            let v = self.try_dunder(it, "__next__", Vec::new()).unwrap()?;
                            if matches!(v, Value::Nil) {
                                pc = *jump_end;
                            } else {
                                regs[*var_reg as usize] = v;
                                init[*var_reg as usize] = true;
                            }
                            Ok(None)
                        } else {
                            Err("value is not iterable".into())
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
                            regs[*var_reg as usize] = item;
                            init[*var_reg as usize] = true;
                            regs[*idx_reg as usize] = Value::Int((idx + 1) as i64);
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
                    regs[*dst as usize] = Value::List(Rc::new(RefCell::new(vec)));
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
                        self.map_set(&map, regs[s + i * 2].clone(), regs[s + i * 2 + 1].clone())?;
                    }
                    regs[*dst as usize] = Value::Map(map);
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
                                regs[*dst as usize] = Value::List(Rc::new(RefCell::new(v)));
                                Ok(None)
                            }
                        }
                        _ => Err("range bounds must be ints".into()),
                    }
                }
                Op::FormatStr { dst, parts } => {
                    let mut out = String::new();
                    for p in parts {
                        match p {
                            FPartCompiled::Lit(s) => out.push_str(s),
                            FPartCompiled::Reg(r) => {
                                let v = regs[*r as usize].clone();
                                out.push_str(&self.format_val(&v, true, 0)?);
                            }
                        }
                    }
                    regs[*dst as usize] = Value::Str(Rc::new(out));
                    Ok(None)
                }
                Op::GetIndex { dst, obj, idx } => {
                    let o = regs[*obj as usize].clone();
                    let i = regs[*idx as usize].clone();
                    if let Value::Map(ref m) = o {
                        let hit = self
                            .map_get(m, &i)?
                            .ok_or_else(|| "key not found".to_string())?;
                        regs[*dst as usize] = hit;
                        Ok(None)
                    } else if let Some(res) = self.try_dunder(o.clone(), "__getitem__", vec![i.clone()]) {
                        regs[*dst as usize] = res?;
                        Ok(None)
                    } else {
                        match Interp::vm_index(o, i) {
                            Ok(v) => {
                                regs[*dst as usize] = v;
                                Ok(None)
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
                Op::SetIndex { obj, idx, val } => {
                    let o = regs[*obj as usize].clone();
                    let i = regs[*idx as usize].clone();
                    let v = regs[*val as usize].clone();
                    if let Value::Map(ref m) = o {
                        self.map_set(m, i, v)?;
                        Ok(None)
                    } else if let Some(res) =
                        self.try_dunder(o.clone(), "__setitem__", vec![i.clone(), v.clone()])
                    {
                        res?;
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
                            regs[*dst as usize] = v;
                            Ok(None)
                        }
                        Err(e) => Err(e),
                    }
                }
                Op::GetField { dst, obj, field } => {
                    let fname = &self.prog.names[*field as usize];
                    let found = match &regs[*obj as usize] {
                        Value::Struct { name, fields } => fields
                            .borrow()
                            .iter()
                            .find(|(k, _)| k == fname)
                            .map(|(_, val)| val.clone())
                            .ok_or_else(|| format!("struct '{}' has no field '{}'", name, fname)),
                        other => Err(format!("cannot read field '{}' on {}", fname, other)),
                    };
                    match found {
                        Ok(val) => {
                            regs[*dst as usize] = val;
                            Ok(None)
                        }
                        Err(e) => Err(e),
                    }
                }
                Op::SetField { obj, field, val } => {
                    let fname = &self.prog.names[*field as usize];
                    let new_v = regs[*val as usize].clone();
                    match &regs[*obj as usize] {
                        Value::Struct { name, fields } => {
                            let mut b = fields.borrow_mut();
                            if let Some((_, slot)) = b.iter_mut().find(|(k, _)| k == fname) {
                                *slot = new_v;
                                Ok(None)
                            } else {
                                Err(format!("struct '{}' has no field '{}'", name, fname))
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
                    let args = regs[s..s + n].to_vec();
                    match self.call_fn_id(*fn_id as usize, args) {
                        Ok(v) => {
                            regs[*dst as usize] = v;
                            Ok(None)
                        }
                        Err(e) => Err(e),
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
                        regs[i] = regs[s + i].clone();
                        init[i] = true;
                    }
                    init[n..].fill(false);
                    handlers.clear();
                    pc = 0;
                    continue;
                }
                Op::CallValue {
                    dst,
                    callee,
                    arg_start,
                    argc,
                } => {
                    let s = *arg_start as usize;
                    let n = *argc as usize;
                    let args = regs[s..s + n].to_vec();
                    let cv = regs[*callee as usize].clone();
                    let res = match cv {
                        Value::Func(def, cap) => self.call_func_value(&def, &cap, args),
                        other => {
                            if let Some(res) = self.try_dunder(other.clone(), "__call__", args) {
                                res
                            } else {
                                Err(format!("cannot call value: {}", other))
                            }
                        }
                    };
                    match res {
                        Ok(v) => {
                            regs[*dst as usize] = v;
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
                            parts.push(self.format_val(v, true, 0)?);
                        }
                        println!("{}", parts.join(" "));
                        regs[*dst as usize] = Value::Nil;
                        Ok(None)
                    } else if bname == "str" {
                        let v = args.first().cloned().unwrap_or(Value::Nil);
                        let s = self.format_val(&v, true, 0)?;
                        regs[*dst as usize] = Value::Str(Rc::new(s));
                        Ok(None)
                    } else if bname == "len"
                        && matches!(args.first(), Some(Value::Struct { .. }))
                    {
                        let recv = args[0].clone();
                        if let Some(res) = self.try_dunder(recv, "__len__", Vec::new()) {
                            match res? {
                                Value::Int(lv) => {
                                    regs[*dst as usize] = Value::Int(lv);
                                    Ok(None)
                                }
                                _ => Err("__len__ must return int".into()),
                            }
                        } else {
                            Err("len(): invalid arguments".into())
                        }
                    } else if bname == "likely" || bname == "unlikely" {
                        let v = args
                            .first()
                            .ok_or_else(|| format!("{}(): invalid arguments", bname))?
                            .clone();
                        let truth = self.value_truthy(&v)?;
                        regs[*dst as usize] = Value::Bool(truth);
                        Ok(None)
                    } else if bname == "assert" {
                        let ok = match args.first() {
                            Some(v) => {
                                let cv = v.clone();
                                self.value_truthy(&cv)?
                            }
                            None => false,
                        };
                        if !ok {
                            return Err("assertion failed".into());
                        }
                        regs[*dst as usize] = Value::Nil;
                        Ok(None)
                    } else {
                        match Interp::vm_builtin(&bname, &args) {
                            Ok(Some(v)) => {
                                regs[*dst as usize] = v;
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
                    for (fid, reg) in fields {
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
                        let mut fvec = Vec::with_capacity(sd.fields.len());
                        for f in &sd.fields {
                            let v = provided
                                .iter()
                                .find(|(k, _)| k == &f.name)
                                .map(|(_, v)| v.clone())
                                .unwrap_or(Value::Nil);
                            fvec.push((f.name.clone(), v));
                        }
                        regs[*dst as usize] = Value::Struct {
                            name: sd.name.clone(),
                            fields: Rc::new(RefCell::new(fvec)),
                        };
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
                        let mut fvec = Vec::with_capacity(sd.fields.len());
                        for (i, f) in sd.fields.iter().enumerate() {
                            let val = if i < n {
                                regs[s + i].clone()
                            } else {
                                Value::Nil
                            };
                            fvec.push((f.name.clone(), val));
                        }
                        regs[*dst as usize] = Value::Struct {
                            name: sd.name.clone(),
                            fields: Rc::new(RefCell::new(fvec)),
                        };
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
                    regs[*dst as usize] = Value::Func(fdef, Rc::new(caps));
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
                } => {
                    let mname = self.prog.names[*method as usize].clone();
                    let s = *arg_start as usize;
                    let n = *argc as usize;
                    let args = regs[s..s + n].to_vec();

                    let shadowed_recv = if let Some(ls) = local_slot {
                        if init[*ls as usize] {
                            Some(regs[*ls as usize].clone())
                        } else {
                            None
                        }
                    } else if let Some(gs) = global_slot {
                        self.globals[*gs as usize].clone()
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
                            regs[*dst as usize] = v;
                            Ok(None)
                        }
                        Err(e) => Err(e),
                    }
                }
                Op::PushHandler {
                    catch_reg,
                    catch_pc,
                } => {
                    handlers.push((*catch_reg, *catch_pc));
                    Ok(None)
                }
                Op::PopHandler => {
                    handlers.pop();
                    Ok(None)
                }
                Op::Raise(r) => {
                    let v = regs[*r as usize].clone();
                    let msg = self.format_val(&v, true, 0)?;
                    Err(msg)
                }
                Op::Return(r) => Ok(Some(regs[*r as usize].clone())),
            };

            match step_res {
                Ok(Some(ret_val)) => return Ok(ret_val),
                Ok(None) => {}
                Err(err_msg) => {
                    if let Some((catch_reg, catch_pc)) = handlers.pop() {
                        regs[catch_reg as usize] = Value::Str(Rc::new(err_msg));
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
            .ok_or_else(|| format!("unknown module function '{}.{}'", mod_name, fn_name))?;
        if args.len() != spec.arity as usize {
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
        let fid = *self.prog.methods.get(&(sname, method.to_string()))?;
        let mut full_args = Vec::with_capacity(1 + args.len());
        full_args.push(recv);
        full_args.extend(args);
        Some(self.call_fn_id(fid as usize, full_args))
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
                        return Ok(Value::List(Rc::new(RefCell::new(out))));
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
                        return Ok(Value::List(Rc::new(RefCell::new(out))));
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
                                map.set(k, Value::List(Rc::new(RefCell::new(vec![item]))));
                            }
                        }
                        return Ok(Value::Map(Rc::new(RefCell::new(map))));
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
            let key = (name.clone(), mname.to_string());
            if let Some(&fid) = self.prog.methods.get(&key) {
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
            return Err(format!("no method '{}' on struct '{}'", mname, name));
        }

        let _ = (values_eq, num_of, cmp_values, LumenMap::default);
        Err(format!("unknown method '{}'", mname))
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
