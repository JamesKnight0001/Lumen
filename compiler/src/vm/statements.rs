//! Compiling statements to bytecode.

use super::*;

impl<'a> FnCompiler<'a> {
    pub(super) fn compile_let(&mut self, name: &str, value: &Expr) -> Result<(), String> {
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

    pub(super) fn compile_assign(&mut self, target: &Expr, value: &Expr) -> Result<(), String> {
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
                let val_r = if writes_no_locals(obj) {
                    self.operand(value)?
                } else {
                    self.compile_expr(value)?
                };
                let obj_r = self.compile_expr(obj)?;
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
                // The right side runs first, then the object, then the index.
                // An operand may be a local's own register, unless a later
                // part could write to that local.
                let index_pure = writes_no_locals(index);
                let val_r = if index_pure && writes_no_locals(obj) {
                    self.operand(value)?
                } else {
                    self.compile_expr(value)?
                };
                let obj_r = if index_pure {
                    self.operand(obj)?
                } else {
                    self.compile_expr(obj)?
                };
                let idx_r = self.operand(index)?;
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

    pub(super) fn compile_stmt(&mut self, stmt: &Stmt) -> Result<(), String> {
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
                let line = self.last_line();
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
                    let (own, ebody) = crate::ast::elif_line(ebody);
                    self.compile_stmt(&Stmt::SrcLine(own.unwrap_or(line)))?;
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

    pub(super) fn compile_for_top_or_local(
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

        // `range(n)` counts as well, without a list of its numbers.
        let zero = Expr::Int(0);
        let bounds = match iter {
            Expr::Range { lo, hi } => Some((&**lo, &**hi)),
            Expr::Call { callee, args } if matches!(&**callee, Expr::Ident(n) if n == "range") => match args.as_slice() {
                [hi] => Some((&zero, hi)),
                [lo, hi] => Some((lo, hi)),
                _ => None,
            },
            _ => None,
        };
        if let Some((lo, hi)) = bounds {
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
}
