//! Building the representation from a function.

use super::*;

pub(super) struct Lowerer<'a> {
    pub(super) f: MirFn,
    pub(super) sigs: &'a SigMap,

    pub(super) current_def: HashMap<String, HashMap<BlockId, Val>>,

    pub(super) var_dom: HashMap<String, Dom>,

    pub(super) preds: HashMap<BlockId, Vec<BlockId>>,

    pub(super) sealed: std::collections::HashSet<BlockId>,

    pub(super) incomplete_phis: HashMap<BlockId, Vec<(String, Vreg)>>,

    pub(super) loops: Vec<(BlockId, BlockId)>,

    pub(super) cur: Option<BlockId>,

    pub(super) cur_line: u32,
}

impl<'a> Lowerer<'a> {
    pub(super) fn new(name: &str, params: &[crate::ast::Param], ret_float: bool, sigs: &'a SigMap) -> Self {
        let param_float: Vec<bool> = params
            .iter()
            .map(|p| matches!(&p.ty, crate::ast::Type::Named(n) if n == "f64"))
            .collect();
        let mut f = MirFn::new(name, param_float.clone(), ret_float);
        let entry = f.new_block();
        f.entry = entry;
        let mut lw = Lowerer {
            f,
            sigs,
            current_def: HashMap::new(),
            var_dom: HashMap::new(),
            preds: HashMap::new(),
            sealed: std::collections::HashSet::new(),
            incomplete_phis: HashMap::new(),
            loops: Vec::new(),
            cur: Some(entry),
            cur_line: 0,
        };

        lw.sealed.insert(entry);

        for (i, p) in params.iter().enumerate() {
            let dom = if param_float[i] { Dom::Float } else { Dom::Int };
            lw.var_dom.insert(p.name.clone(), dom);
            lw.write_var(&p.name, entry, Val::Param(i as u32));
        }
        lw
    }

    pub(super) fn write_var(&mut self, name: &str, block: BlockId, val: Val) {
        self.current_def
            .entry(name.to_string())
            .or_default()
            .insert(block, val);
    }

    pub(super) fn read_var(&mut self, name: &str, block: BlockId) -> Val {
        if let Some(v) = self
            .current_def
            .get(name)
            .and_then(|m| m.get(&block))
            .copied()
        {
            return v;
        }
        self.read_rec(name, block)
    }

    // SSA name lookup that crosses block boundaries (Braun et al.). For an
    // unsealed block we cannot yet know all predecessors, so we park an
    // incomplete phi and fill its operands when the block is sealed.
    pub(super) fn read_rec(&mut self, name: &str, block: BlockId) -> Val {
        let val = if !self.sealed.contains(&block) {
            let phi = self.fresh_phi(block);
            self.incomplete_phis
                .entry(block)
                .or_default()
                .push((name.to_string(), phi));
            Val::Vreg(phi)
        } else {
            let preds = self.preds.get(&block).cloned().unwrap_or_default();
            if preds.len() == 1 {
                self.read_var(name, preds[0])
            } else if preds.is_empty() {
                // Unreachable read (entry has no preds): pick a typed zero so
                // we never emit a dangling vreg.
                let dom = self.var_dom.get(name).copied().unwrap_or(Dom::Int);
                match dom {
                    Dom::Int => Val::IntConst(0),
                    Dom::Float => Val::float(0.0),
                }
            } else {
                let phi = self.fresh_phi(block);
                self.write_var(name, block, Val::Vreg(phi));
                self.add_phis(name, block, phi);
                self.drop_phi(block, phi)
            }
        };
        self.write_var(name, block, val);
        val
    }

    pub(super) fn fresh_phi(&mut self, block: BlockId) -> Vreg {
        let dst = self.f.fresh_vreg();

        let pos = self
            .f
            .block(block)
            .insts
            .iter()
            .take_while(|i| matches!(i, Inst::Phi { .. }))
            .count();
        self.f
            .block_mut(block)
            .insts
            .insert(pos, Inst::Phi { dst, srcs: vec![] });
        dst
    }

    pub(super) fn add_phis(&mut self, name: &str, block: BlockId, phi: Vreg) {
        let preds = self.preds.get(&block).cloned().unwrap_or_default();
        let mut srcs = Vec::with_capacity(preds.len());
        for p in &preds {
            let pv = self.read_var(name, *p);
            srcs.push((*p, pv));
        }
        self.set_phis(block, phi, srcs);
    }

    pub(super) fn set_phis(&mut self, block: BlockId, phi: Vreg, srcs: Vec<(BlockId, Val)>) {
        for i in &mut self.f.block_mut(block).insts {
            if let Inst::Phi { dst, srcs: s } = i {
                if *dst == phi {
                    *s = srcs;
                    return;
                }
            }
        }
    }

    pub(super) fn phi_srcs(&self, block: BlockId, phi: Vreg) -> Vec<(BlockId, Val)> {
        for i in &self.f.block(block).insts {
            if let Inst::Phi { dst, srcs } = i {
                if *dst == phi {
                    return srcs.clone();
                }
            }
        }
        vec![]
    }

    // Trivial-phi elimination: if a phi's only distinct operand (ignoring self
    // references) is a single value, the phi is redundant. Replace it everywhere
    // so SSA stays minimal and downstream uses see the real def.
    pub(super) fn drop_phi(&mut self, block: BlockId, phi: Vreg) -> Val {
        let srcs = self.phi_srcs(block, phi);
        let mut same: Option<Val> = None;
        for (_, v) in &srcs {
            if *v == Val::Vreg(phi) {
                continue;
            }
            if let Some(s) = same {
                if s != *v {
                    // Two genuinely different operands: phi is real, keep it.
                    return Val::Vreg(phi);
                }
            } else {
                same = Some(*v);
            }
        }
        let replacement = same.unwrap_or(Val::Vreg(phi));

        self.f
            .block_mut(block)
            .insts
            .retain(|i| !matches!(i, Inst::Phi { dst, .. } if *dst == phi));
        self.replace_uses(Val::Vreg(phi), replacement);
        replacement
    }

    pub(super) fn replace_uses(&mut self, old: Val, new: Val) {
        for b in &mut self.f.blocks {
            for i in &mut b.insts {
                match i {
                    Inst::Bin { a, b: bb, .. } => {
                        if *a == old {
                            *a = new;
                        }
                        if *bb == old {
                            *bb = new;
                        }
                    }
                    Inst::Un { a, .. } => {
                        if *a == old {
                            *a = new;
                        }
                    }
                    Inst::Move { src, .. } => {
                        if *src == old {
                            *src = new;
                        }
                    }
                    Inst::Call { args, .. } => {
                        for a in args {
                            if *a == old {
                                *a = new;
                            }
                        }
                    }
                    Inst::Ret(Some(v)) => {
                        if *v == old {
                            *v = new;
                        }
                    }
                    Inst::Br { cond, .. } => {
                        if *cond == old {
                            *cond = new;
                        }
                    }
                    Inst::Phi { srcs, .. } => {
                        for (_, v) in srcs {
                            if *v == old {
                                *v = new;
                            }
                        }
                    }
                    Inst::Ret(None) | Inst::Jmp(_) => {}
                }
            }
        }
        for m in self.current_def.values_mut() {
            for v in m.values_mut() {
                if *v == old {
                    *v = new;
                }
            }
        }
    }

    // Sealing a block declares all its predecessors known. Now we can fill in
    // any incomplete phis we parked earlier and collapse the trivial ones.
    pub(super) fn seal_block(&mut self, block: BlockId) {
        if self.sealed.contains(&block) {
            return;
        }
        if let Some(phis) = self.incomplete_phis.remove(&block) {
            for (name, phi) in phis {
                self.add_phis(&name, block, phi);

                let v = self.drop_phi(block, phi);
                if v != Val::Vreg(phi) {
                    self.write_var(&name, block, v);
                }
            }
        }
        self.sealed.insert(block);
    }

    pub(super) fn add_edge(&mut self, from: BlockId, to: BlockId) {
        self.preds.entry(to).or_default().push(from);
    }

    pub(super) fn emit(&mut self, inst: Inst) {
        let b = self.cur.expect("emit into terminated block");
        self.f.block_mut(b).insts.push(inst);
    }

    pub(super) fn emit_bin(&mut self, op: BinKind, a: Val, b: Val, wrap: bool) -> Val {
        let dst = self.f.fresh_vreg();
        self.emit(Inst::Bin {
            dst,
            op,
            a,
            b,
            wrap,
        });
        Val::Vreg(dst)
    }

    pub(super) fn terminate(&mut self, term: Inst) {
        debug_assert!(term.is_terminator());
        self.emit(term);
        self.cur = None;
    }

    pub(super) fn expr_dom(&self, e: &Expr) -> Dom {
        match e {
            Expr::Int(_) | Expr::Bool(_) => Dom::Int,
            Expr::Float(_) => Dom::Float,
            Expr::Ident(n) => self.var_dom.get(n).copied().unwrap_or(Dom::Int),
            Expr::Unary { op, expr } => match op {
                UnOp::Neg => self.expr_dom(expr),
                UnOp::Not => Dom::Int,
                UnOp::BitNot => unreachable!("bitnot not MIR-eligible"),
            },
            Expr::Binary { op, lhs, rhs } => match op {
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or
                | BinOp::In
                | BinOp::NotIn => Dom::Int,

                _ => {
                    if self.expr_dom(lhs).is_float() || self.expr_dom(rhs).is_float() {
                        Dom::Float
                    } else {
                        Dom::Int
                    }
                }
            },
            Expr::Call { callee, .. } => {
                if let Expr::Ident(n) = &**callee {
                    if self.sigs.ret_float.get(n).copied().unwrap_or(false) {
                        return Dom::Float;
                    }
                }
                Dom::Int
            }
            Expr::IfElse { then, els, .. } => {
                if self.expr_dom(then).is_float() || self.expr_dom(els).is_float() {
                    Dom::Float
                } else {
                    Dom::Int
                }
            }
            _ => Dom::Int,
        }
    }

    pub(super) fn lower_expr(&mut self, e: &Expr) -> Val {
        match e {
            // Lumen ints are 48-bit; fold the literal into range at lowering time
            // so both backends see the same already-wrapped constant.
            Expr::Int(n) => Val::IntConst(crate::ast::wrap48(*n)),
            Expr::Float(x) => Val::float(*x),
            Expr::Bool(b) => Val::IntConst(if *b { 1 } else { 0 }),
            Expr::Ident(n) => {
                let b = self.cur.expect("expr in terminated block");
                self.read_var(n, b)
            }
            Expr::Unary { op, expr } => {
                let a = self.lower_expr(expr);
                match op {
                    UnOp::Neg => {
                        let dst = self.f.fresh_vreg();
                        let (k, wrap) = if self.expr_dom(expr).is_float() {
                            (UnKind::FNeg, false)
                        } else {
                            (UnKind::INeg, true)
                        };
                        self.emit(Inst::Un {
                            dst,
                            op: k,
                            a,
                            wrap,
                        });
                        self.f.fault_lines.insert(dst, self.cur_line);
                        Val::Vreg(dst)
                    }
                    UnOp::Not => self.emit_bin(BinKind::IEq, a, Val::IntConst(0), false),
                    UnOp::BitNot => unreachable!("bitnot not MIR-eligible"),
                }
            }
            Expr::Binary { op, lhs, rhs } => self.lower_binary(*op, lhs, rhs),
            Expr::Method { .. } => {
                let (inst, a, b) = crate::types::wrapping_math(e).expect("a MIR-eligible method");
                let kind = match inst {
                    "add" => BinKind::IAdd,
                    "sub" => BinKind::ISub,
                    _ => BinKind::IMul,
                };
                let (a, b) = (self.lower_expr(a), self.lower_expr(b));
                // Without a fault line the result wraps.
                self.emit_bin(kind, a, b, true)
            }
            Expr::Call { callee, args } => {
                let name = match &**callee {
                    Expr::Ident(n) => n.clone(),
                    _ => unreachable!("gate admits only direct-name calls"),
                };
                let arg_vals: Vec<Val> = args.iter().map(|a| self.lower_expr(a)).collect();
                let is_float = self.sigs.ret_float.get(&name).copied().unwrap_or(false);
                let dst = self.f.fresh_vreg();
                self.emit(Inst::Call {
                    dst,
                    callee: name,
                    args: arg_vals,
                    is_float,
                });
                Val::Vreg(dst)
            }
            Expr::IfElse { cond, then, els } => {
                let dom = self.expr_dom(e);
                let then_b = self.f.new_block();
                let else_b = self.f.new_block();
                let join_b = self.f.new_block();
                let cur = self.cur.expect("ifelse in terminated block");
                let cv = self.lower_cond(cond);
                self.add_edge(cur, then_b);
                self.add_edge(cur, else_b);
                self.terminate(Inst::Br {
                    cond: cv,
                    t: then_b,
                    f: else_b,
                });
                self.seal_block(then_b);
                self.seal_block(else_b);

                let tmp = format!("__ifx{}", self.f.next_vreg);
                self.var_dom.insert(tmp.clone(), dom);

                self.cur = Some(then_b);
                let tv = self.lower_expr(then);
                let then_end = self.cur.unwrap();
                self.write_var(&tmp, then_end, tv);
                self.add_edge(then_end, join_b);
                self.terminate(Inst::Jmp(join_b));

                self.cur = Some(else_b);
                let ev = self.lower_expr(els);
                let else_end = self.cur.unwrap();
                self.write_var(&tmp, else_end, ev);
                self.add_edge(else_end, join_b);
                self.terminate(Inst::Jmp(join_b));

                self.seal_block(join_b);
                self.cur = Some(join_b);
                self.read_var(&tmp, join_b)
            }
            _ => unreachable!("gate admits only numeric scalar expressions"),
        }
    }

    pub(super) fn lower_binary(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr) -> Val {
        if matches!(op, BinOp::And | BinOp::Or) {
            return self.lower_shortcct(op, lhs, rhs);
        }
        let float = self.expr_dom(lhs).is_float() || self.expr_dom(rhs).is_float();
        let a = self.lower_expr(lhs);
        let b = self.lower_expr(rhs);
        let (kind, wrap) = self.bin_kind(op, float, rhs);
        let v = self.emit_bin(kind, a, b, wrap);

        if matches!(
            kind,
            BinKind::IDiv
                        | BinKind::IMod
                        | BinKind::DivConst(_)
                        | BinKind::ModConst(_)
                        | BinKind::IAdd
                        | BinKind::ISub
                        | BinKind::IMul
        ) {
            // Remember the source line of each integer operation that can
            // raise: a zero divisor, or a result that does not fit.
            if let Val::Vreg(dst) = v {
                self.f.fault_lines.insert(dst, self.cur_line);
            }
        }
        v
    }

    pub(super) fn bin_kind(&self, op: BinOp, float: bool, rhs: &Expr) -> (BinKind, bool) {
        use BinKind::*;
        match (op, float) {
            // Only integer add/sub/mul wrap to 48 bits; float ops and comparisons never do.
            (BinOp::Add | BinOp::AddAssign, false) => (IAdd, true),
            (BinOp::Sub, false) => (ISub, true),
            (BinOp::Mul, false) => (IMul, true),
            (BinOp::Add | BinOp::AddAssign, true) => (FAdd, false),
            (BinOp::Sub, true) => (FSub, false),
            (BinOp::Mul, true) => (FMul, false),
            (BinOp::Div, true) => (FDiv, false),
            // Constant divisor: strength-reduce to a magic-number divide (DivConst);
            // fall back to a real IDiv only for a runtime or zero divisor.
            (BinOp::Div, false) => match const_int(rhs) {
                Some(c) if c != 0 => (DivConst(c), false),
                _ => (IDiv, false),
            },
            (BinOp::Mod, false) => match const_int(rhs) {
                Some(c) if c != 0 => (ModConst(c), false),
                _ => (IMod, false),
            },
            (BinOp::Eq, false) => (IEq, false),
            (BinOp::Ne, false) => (INe, false),
            (BinOp::Lt, false) => (ILt, false),
            (BinOp::Le, false) => (ILe, false),
            (BinOp::Gt, false) => (IGt, false),
            (BinOp::Ge, false) => (IGe, false),
            (BinOp::Eq, true) => (FEq, false),
            (BinOp::Ne, true) => (FNe, false),
            (BinOp::Lt, true) => (FLt, false),
            (BinOp::Le, true) => (FLe, false),
            (BinOp::Gt, true) => (FGt, false),
            (BinOp::Ge, true) => (FGe, false),

            _ => unreachable!("unsupported binary op reached MIR lowering: {:?}", op),
        }
    }

    pub(super) fn lower_shortcct(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr) -> Val {
        let rhs_b = self.f.new_block();
        let join_b = self.f.new_block();
        let cur = self.cur.expect("sc in terminated block");
        let lv = self.lower_cond(lhs);
        let tmp = format!("__scx{}", self.f.next_vreg);
        self.var_dom.insert(tmp.clone(), Dom::Int);
        let (t_target, f_target) = (rhs_b, join_b);
        self.add_edge(cur, rhs_b);
        self.add_edge(cur, join_b);

        let sc_const = if matches!(op, BinOp::And) { 0 } else { 1 };

        let (br_t, br_f) = if matches!(op, BinOp::And) {
            (t_target, f_target)
        } else {
            (f_target, t_target)
        };
        self.write_var(&tmp, cur, Val::IntConst(sc_const));
        self.terminate(Inst::Br {
            cond: lv,
            t: br_t,
            f: br_f,
        });
        self.seal_block(rhs_b);

        self.cur = Some(rhs_b);
        let rv = self.lower_cond(rhs);
        let rhs_end = self.cur.unwrap();
        self.write_var(&tmp, rhs_end, rv);
        self.add_edge(rhs_end, join_b);
        self.terminate(Inst::Jmp(join_b));

        self.seal_block(join_b);
        self.cur = Some(join_b);
        self.read_var(&tmp, join_b)
    }

    pub(super) fn lower_cond(&mut self, e: &Expr) -> Val {
        match e {
            Expr::Binary {
                op:
                    BinOp::Eq
                    | BinOp::Ne
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
                    | BinOp::And
                    | BinOp::Or,
                ..
            } => self.lower_expr(e),
            _ => {
                let float = self.expr_dom(e).is_float();
                let v = self.lower_expr(e);
                let (k, zero) = if float {
                    (BinKind::FNe, Val::float(0.0))
                } else {
                    (BinKind::INe, Val::IntConst(0))
                };
                self.emit_bin(k, v, zero, false)
            }
        }
    }

    pub(super) fn lower_block(&mut self, body: &[Stmt]) {
        for s in body {
            if self.cur.is_none() {
                break;
            }
            self.lower_stmt(s);
        }
    }

    pub(super) fn lower_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::SrcLine(_) | Stmt::Break | Stmt::Continue => match s {
                Stmt::Break => {
                    if let Some(&(_, brk)) = self.loops.last() {
                        let cur = self.cur.unwrap();
                        self.add_edge(cur, brk);
                        self.terminate(Inst::Jmp(brk));
                    }
                }
                Stmt::Continue => {
                    if let Some(&(cont, _)) = self.loops.last() {
                        let cur = self.cur.unwrap();
                        self.add_edge(cur, cont);
                        self.terminate(Inst::Jmp(cont));
                    }
                }
                _ => {
                    if let Stmt::SrcLine(n) = s {
                        self.cur_line = *n;
                    }
                }
            },
            Stmt::Yield(_) => unreachable!("MIR eligibility rejects Stmt::Yield"),
            Stmt::Let { name, value, .. } => {
                let dom = self.expr_dom(value);
                let v = self.lower_expr(value);
                self.var_dom.insert(name.clone(), dom);
                let b = self.cur.unwrap();
                self.write_var(name, b, v);
            }
            Stmt::Assign { target, value } => {
                let name = match target {
                    Expr::Ident(n) => n.clone(),
                    _ => unreachable!("gate admits only ident assignment targets"),
                };
                let v = self.lower_expr(value);
                let b = self.cur.unwrap();
                self.write_var(&name, b, v);
            }
            Stmt::ExprStmt(e) => {
                let _ = self.lower_expr(e);
            }
            Stmt::Return(opt) => {
                let v = opt.as_ref().map(|e| self.lower_expr(e));
                self.terminate(Inst::Ret(v));
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => self.lower_if(cond, then, elifs, els),
            Stmt::While { cond, body } => self.lower_while(cond, body),
            Stmt::For { var, iter, body } => self.lower_range(var, iter, body),

            Stmt::Try { .. }
            | Stmt::Unsafe(_)
            | Stmt::Defer(_)
            | Stmt::ErrDefer(_)
            | Stmt::DerefAssign { .. }
            | Stmt::Raise(_) => {
                unreachable!("try/unsafe/defer/deref/raise are not MIR-eligible (see stmt_ok)")
            }
        }
    }

    pub(super) fn lower_if(
        &mut self,
        cond: &Expr,
        then: &[Stmt],
        elifs: &[(Expr, Vec<Stmt>)],
        els: &Option<Vec<Stmt>>,
    ) {
        let then_b = self.f.new_block();
        let else_b = self.f.new_block();
        let join_b = self.f.new_block();
        let cur = self.cur.unwrap();
        let cv = self.lower_cond(cond);
        self.add_edge(cur, then_b);
        self.add_edge(cur, else_b);
        self.terminate(Inst::Br {
            cond: cv,
            t: then_b,
            f: else_b,
        });

        self.seal_block(then_b);
        self.seal_block(else_b);

        self.cur = Some(then_b);
        self.lower_block(then);
        if self.cur.is_some() {
            let b = self.cur.unwrap();
            self.add_edge(b, join_b);
            self.terminate(Inst::Jmp(join_b));
        }

        self.cur = Some(else_b);
        if elifs.is_empty() {
            if let Some(eb) = els {
                self.lower_block(eb);
            }
            if self.cur.is_some() {
                let b = self.cur.unwrap();
                self.add_edge(b, join_b);
                self.terminate(Inst::Jmp(join_b));
            }
        } else {
            let (c0, b0) = &elifs[0];
            let rest = &elifs[1..];
            self.lower_if(c0, b0, rest, els);
            if self.cur.is_some() {
                let b = self.cur.unwrap();
                self.add_edge(b, join_b);
                self.terminate(Inst::Jmp(join_b));
            }
        }

        self.seal_block(join_b);
        self.cur = Some(join_b);
    }

    pub(super) fn lower_while(&mut self, cond: &Expr, body: &[Stmt]) {
        let header = self.f.new_block();
        let body_b = self.f.new_block();
        let exit_b = self.f.new_block();
        let cur = self.cur.unwrap();
        self.add_edge(cur, header);
        self.terminate(Inst::Jmp(header));

        self.cur = Some(header);
        let cv = self.lower_cond(cond);
        self.add_edge(header, body_b);
        self.add_edge(header, exit_b);
        self.terminate(Inst::Br {
            cond: cv,
            t: body_b,
            f: exit_b,
        });

        self.seal_block(body_b);

        self.loops.push((header, exit_b));
        self.cur = Some(body_b);
        self.lower_block(body);
        if self.cur.is_some() {
            let b = self.cur.unwrap();
            self.add_edge(b, header);
            self.terminate(Inst::Jmp(header));
        }
        self.loops.pop();

        self.seal_block(header);
        self.seal_block(exit_b);
        self.cur = Some(exit_b);
    }

    pub(super) fn lower_range(&mut self, var: &str, iter: &Expr, body: &[Stmt]) {
        let (lo, hi) = match iter {
            Expr::Range { lo, hi } => (lo, hi),
            _ => unreachable!("gate admits only for-range"),
        };

        let lo_v = self.lower_expr(lo);
        let hi_v = self.lower_expr(hi);
        self.var_dom.insert(var.to_string(), Dom::Int);

        let limit = format!("__lim{}", self.f.next_vreg);
        self.var_dom.insert(limit.clone(), Dom::Int);

        let header = self.f.new_block();
        let body_b = self.f.new_block();
        let cont_b = self.f.new_block();
        let exit_b = self.f.new_block();

        let cur = self.cur.unwrap();
        self.write_var(var, cur, lo_v);
        self.write_var(&limit, cur, hi_v);
        self.add_edge(cur, header);
        self.terminate(Inst::Jmp(header));

        self.cur = Some(header);
        let vv = self.read_var(var, header);
        let lv = self.read_var(&limit, header);
        let cv = self.emit_bin(BinKind::ILt, vv, lv, false);
        self.add_edge(header, body_b);
        self.add_edge(header, exit_b);
        self.terminate(Inst::Br {
            cond: cv,
            t: body_b,
            f: exit_b,
        });

        self.seal_block(body_b);

        self.loops.push((cont_b, exit_b));
        self.cur = Some(body_b);
        self.lower_block(body);
        if self.cur.is_some() {
            let b = self.cur.unwrap();
            self.add_edge(b, cont_b);
            self.terminate(Inst::Jmp(cont_b));
        }
        self.loops.pop();

        self.seal_block(cont_b);

        self.cur = Some(cont_b);
        let cvv = self.read_var(var, cont_b);
        let nv = self.emit_bin(BinKind::IAdd, cvv, Val::IntConst(1), true);
        self.write_var(var, cont_b, nv);
        self.add_edge(cont_b, header);
        self.terminate(Inst::Jmp(header));

        self.seal_block(header);
        self.seal_block(exit_b);
        self.cur = Some(exit_b);
    }

    pub(super) fn finish(mut self) -> MirFn {
        if let Some(b) = self.cur.take() {
            let v = if self.f.ret_float {
                Val::float(0.0)
            } else {
                Val::IntConst(0)
            };
            self.f.block_mut(b).insts.push(Inst::Ret(Some(v)));
        }
        self.f
    }
}

pub(super) fn const_int(e: &Expr) -> Option<i64> {
    match e {
        Expr::Int(n) => Some(crate::ast::wrap48(*n)),
        Expr::Unary {
            op: UnOp::Neg,
            expr,
        } => const_int(expr).map(|n| crate::ast::wrap48(-n)),
        _ => None,
    }
}

pub fn lower_fn(f: &FnDef, sigs: &SigMap) -> Result<MirFn, String> {
    let ret_float = matches!(&f.ret, crate::ast::Type::Named(n) if n == "f64");
    let mut lw = Lowerer::new(&f.name, &f.params, ret_float, sigs);
    lw.lower_block(&f.body);
    let mir = lw.finish();
    mir.validate()?;
    Ok(mir)
}
