//! The instruction loop.

use super::*;

impl Vm {
    #[inline(always)]
    pub(super) fn exec_chunk(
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
    pub(super) fn exec_chunk_body(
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
                        Err(format!("undefined variable: {}", crate::imports::source_name(&self.prog.names[*name as usize])))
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
                                crate::imports::source_name(&self.prog.names[*name as usize])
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
                            crate::imports::source_name(&self.prog.names[*name as usize])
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
                                let n = vm_try!('op, crate::int_ops::negate(*n));
                                Value::store(&mut regs[*dst as usize], Value::Int(n));
                                init[*dst as usize] = true;
                                Ok(None)
                            }
                            Value::Float(x) => {
                                Value::store(&mut regs[*dst as usize], Value::Float(-*x));
                                init[*dst as usize] = true;
                                Ok(None)
                            }
                            v => Err(crate::interp::unary_error("-", v)),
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
                        Value::Struct { .. } | Value::Nil => {
                            let truth = vm_try!('op, self.value_truthy(&v));
                            Value::store(&mut regs[*dst as usize], Value::Bool(!truth));
                            init[*dst as usize] = true;
                            Ok(None)
                        }
                        v => Err(crate::interp::unary_error("not", v)),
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
                            v => Err(crate::interp::unary_error("~", v)),
                        }
                    }
                }
                Op::Cast { dst, src, to } => match to.0.apply(&regs[*src as usize], &to.1) {
                    Ok(out) => {
                        Value::store(&mut regs[*dst as usize], out);
                        init[*dst as usize] = true;
                        Ok(None)
                    }
                    Err(e) => Err(e),
                },
                Op::CheckParameter { src, check } => {
                    crate::casts::check_parameter(&regs[*src as usize], &check.0, &check.1).map(|()| None)
                }
                Op::BinOp { dst, op, lhs, rhs } => {
                    let lv = &regs[*lhs as usize];
                    let rv = &regs[*rhs as usize];
                    let sum = match (lv, rv) {
                        (Value::Int(a), Value::Int(b)) => int_arith(*op, *a, *b),
                        _ => None,
                    };
                    let v = match sum {
                        Some(n) => Value::Int(n),
                        None => match fast_binop(*op, lv, rv) {
                            Some(v) => v,
                            None => vm_try!('op, self.binop_generic(*op, lv, rv)),
                        },
                    };
                    Value::store(&mut regs[*dst as usize], v);
                    init[*dst as usize] = true;
                    Ok(None)
                }
                Op::BinOpImm { dst, op, lhs, imm } => {
                    let lv = &regs[*lhs as usize];
                    let v = match lv {
                        Value::Int(a) if is_cmp_op(*op) => Value::Bool(int_cmp(*op, *a, *imm)),
                        Value::Int(a) => match int_arith(*op, *a, *imm) {
                            Some(n) => Value::Int(n),
                            None => vm_try!('op, self.binop_generic(*op, lv, &Value::Int(*imm))),
                        },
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
                    (lo, hi) => Err(crate::interp::range_error(&[lo, hi])),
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
                    (lo, hi, st) => Err(crate::interp::range_error(&[lo, hi, st])),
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
                    // A step past the largest int ends the loop.
                    let next = cur.checked_add(st).unwrap_or(hi);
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
                        // The value itself, not a copy: the loop sees what
                        // its body changes; see `LumenMap::next_key`.
                        let target = match raw {
                            Value::List(_) | Value::Map(_) => raw,
                            Value::Str(s) => Value::new_list(s.pieces().into_iter().map(Value::text).collect()),
                            _ => break 'op Err("for-loop target is not iterable".into()),
                        };
                        Value::store(&mut regs[*vec_reg as usize], target);
                        Value::store(&mut regs[*idx_reg as usize], Value::Int(0));
                        Ok(None)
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
                        let mut idx = match regs[*idx_reg as usize] {
                            Value::Int(n) => n as usize,
                            _ => unreachable!(),
                        };
                        let next_item = match &regs[*vec_reg as usize] {
                            Value::List(v) => v.borrow().get(idx).cloned(),
                            Value::Map(m) => {
                                let mut state = idx as i64;
                                let key = vm_try!('op, m.borrow().next_key(&mut state));
                                // Below, the index moves on by one.
                                idx = state.wrapping_sub(1) as usize;
                                key
                            }
                            _ => None,
                        };
                        if let Some(item) = next_item {
                            Value::store(&mut regs[*var_reg as usize], item);
                            init[*var_reg as usize] = true;
                            Value::store(&mut regs[*idx_reg as usize], Value::Int(idx.wrapping_add(1) as i64));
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
                        (lo, hi) => Err(crate::interp::range_error(&[lo, hi])),
                    }
                }
                Op::FormatStr { dst, parts } => {
                    let mut out: Vec<u8> = Vec::with_capacity(32);
                    for p in parts.iter() {
                        match p {
                            FPartCompiled::Lit(s) => out.extend_from_slice(s.as_bytes()),
                            // Strings and scalars print as their Display text
                            // (format_val's top-level rule); write them in
                            // place instead of building a String per part.
                            FPartCompiled::Reg(r) => match &regs[*r as usize] {
                                Value::Str(s) => out.extend_from_slice(s.as_bytes()),
                                v if v.is_scalar() => {
                                    v.write_to(&mut out);
                                }
                                v => {
                                    let v = v.clone();
                                    out.extend_from_slice(vm_try!('op, self.format_val(&v, true, 0)).as_bytes());
                                }
                            },
                        }
                    }
                    Value::store(&mut regs[*dst as usize], Value::text(out));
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
                        other => Err(crate::interp::no_fields("read", fname, other)),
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
                        Err(format!("undefined variable: {}", crate::imports::source_name(&self.prog.names[*name as usize])))
                    } else {
                        let fname = &self.prog.names[*field as usize];
                        let found = match &regs[*slot as usize] {
                            Value::Struct { name, fields } => {
                                let fs = fields.borrow();
                                find_field(&mut self.field_hints, *field, &fs, fname)
                                    .map(|i| fs[i].1.clone())
                                    .ok_or_else(|| crate::interp::no_field_error(name, &fs, fname))
                            }
                            other => Err(crate::interp::no_fields("read", fname, other)),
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
                        Err(format!("undefined variable: {}", crate::imports::source_name(&self.prog.names[*name as usize])))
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
                            other => Err(crate::interp::no_fields("set", fname, other)),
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
                        other => Err(crate::interp::no_fields("set", fname, other)),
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
                                Err(crate::interp::cannot_call(&other))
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
                        crate::lstr::print_line(&parts);
                        Value::store(&mut regs[*dst as usize], Value::Nil);
                        init[*dst as usize] = true;
                        Ok(None)
                    } else if bname == "str" {
                        let v = args.first().cloned().unwrap_or(Value::Nil);
                        let s = vm_try!('op, self.format_val(&v, true, 0));
                        Value::store(&mut regs[*dst as usize], Value::text(s));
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
                            Err(crate::interp::wrong_argument("len", &args))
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
                    } else if matches!(&*bname, "min" | "max") && args.len() > 1 {
                        let items = Rc::new(RefCell::new(args.to_vec()));
                        let v = vm_try!('op, order::pick(&bname, &items, self));
                        Value::store(&mut regs[*dst as usize], v);
                        init[*dst as usize] = true;
                        Ok(None)
                    } else if let ("min" | "max" | "sum", [value]) = (&*bname, &args[..]) {
                        let items = vm_try!('op, iterate::items_of(self, &bname, value));
                        let v = match &*bname {
                            "sum" => sequences::sum(&items.borrow()),
                            _ => order::pick(&bname, &items, self),
                        };
                        let v = vm_try!('op, v);
                        Value::store(&mut regs[*dst as usize], v);
                        init[*dst as usize] = true;
                        Ok(None)
                    } else {
                        match Interp::vm_builtin(&bname, &args) {
                            Ok(Some(v)) => {
                                Value::store(&mut regs[*dst as usize], v);
                                init[*dst as usize] = true;
                                Ok(None)
                            }
                            Ok(None) => Err(crate::interp::wrong_argument(&bname, &args)),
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
                            err = Some(format!("no field '{}' on struct '{}'", fname, crate::imports::source_name(&sd.name)));
                            break;
                        }
                        if provided.iter().any(|(k, _)| k == fname) {
                            err = Some(format!(
                                "duplicate field '{}' on struct '{}'",
                                fname, crate::imports::source_name(&sd.name)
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
                                let f = if m == "parallel"
                                    || (m == "heap" && self.prog.defines("__lt__"))
                                {
                                    None
                                } else {
                                    let name = &self.prog.names[*method as usize];
                                    let takes = crate::library_arguments::letters(m, name).unwrap_or_default();
                                    crate::builtins::lookup(m, name).map(|f| (f, takes))
                                };
                                self.module_fn_cache.insert(key, f);
                                f
                            }
                        };
                        let engine = |f: &crate::builtins::ModuleFn| {
                            f.module == "set" && crate::interp::set_needs_engine(&regs[s..s + n])
                        };
                        if let Some((spec, takes)) = spec.filter(|(f, _)| !engine(f)) {
                            let module_name = &self.prog.names[*module_name as usize];
                            let method_name = &self.prog.names[*method as usize];
                            if crate::builtins::accepts_arity(module_name, method_name, spec.arity, n) {
                                vm_try!('op, crate::library_arguments::check_letters(takes, module_name, method_name, &regs[s..s + n]));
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
                    Err(self.raised.raise(v, msg))
                }
                Op::Reraise(r) => {
                    let v = regs[*r as usize].clone();
                    let msg = vm_try!('op, self.format_val(&v, true, 0));
                    // A cleanup that raised an error of its own never got
                    // here; what it left lies above this error.
                    if let Some(i) = cleanups.iter().rposition(|c| crate::raised::is_same(&c.value, &v)) {
                        let caught = cleanups.swap_remove(i);
                        cleanups.truncate(i);
                        self.current_line = caught.line;
                        self.error_line = caught.line;
                        self.error_trace = caught.trace;
                        reraised = true;
                    }
                    Err(self.raised.raise(v, msg))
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
                        crate::task_errors::caught_at(if trace.is_empty() { self.current_line } else { line });
                        let value = self.raised.catch(err_msg);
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
                                value: value.clone(),
                                line: if here { self.current_line } else { line },
                                trace,
                            });
                        }
                        Value::store(&mut regs[catch_reg as usize], value);
                        init[catch_reg as usize] = true;
                        pc = catch_pc;
                    } else {
                        return Err(err_msg);
                    }
                }
            }
        }
    }
}
