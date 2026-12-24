//! Compiling expressions to bytecode.

use super::*;
use crate::cabi::DataModel;

impl<'a> FnCompiler<'a> {
    pub(super) fn compile_expr(&mut self, expr: &Expr) -> Result<u16, String> {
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
                let idx = self.add_const(Value::text(s.as_ref().clone()));
                let dst = self.alloc_reg();
                self.emit(Op::LoadConst { dst, idx });
                Ok(dst)
            }
            Expr::ByteStr(b) => {
                let idx = self.add_const(Value::Int(crate::byte_pointers::address_of_bytes(b)));
                let dst = self.alloc_reg();
                self.emit(Op::LoadConst { dst, idx });
                Ok(dst)
            }
            Expr::Utf16Str(units) => {
                let idx = self.add_const(Value::Int(crate::byte_pointers::address(units, 2)));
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
                    to: Box::new((
                        Cast::to(ty, DataModel::host_default()),
                        crate::casts::refusal(ty).unwrap_or_default(),
                    )),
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
                    .ok_or_else(|| crate::dispatch::not_a_struct(&name, self.shared.fn_ids.contains_key(&name)))?;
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
                        if crate::builtin_names::is_builtin_fn(cname) {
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
            | Expr::InlineAsm { .. }
            | Expr::TypeApp { .. }
            | Expr::Lambda { .. } => unreachable!(),
        }
    }
}
