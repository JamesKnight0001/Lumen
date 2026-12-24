//! SSA mid-level IR for the numeric fast path, plus a linear-scan register allocator.
//!
//! Only functions with a purely i64/f64 signature and a numeric-scalar body are
//! lowered here (see mir_eligible); everything else stays on the slow interpreter
//! path. The lowerer builds SSA on the fly (Braun et al. style: read_var /
//! write_var with on-demand, trivially-removable phis), and regalloc assigns
//! x86-64 registers so the interp and native backends produce byte-identical results.

use crate::ast::{BinOp, Expr, FnDef, Stmt, Type, UnOp};
use crate::types::IntInfo;
use std::collections::HashMap;

mod lowering;
pub use lowering::*;

// Gate deciding whether a function may take the MIR fast path. Anything not
// provably numeric-scalar here falls back to the interpreter, so this must only
// admit shapes the lowerer can actually handle.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ScalarKind {
    Int,
    Float,
    Bool,
}

fn scalar_type(t: &Type) -> Option<ScalarKind> {
    match t {
        Type::Named(n) if n == "i64" => Some(ScalarKind::Int),
        Type::Named(n) if n == "f64" => Some(ScalarKind::Float),
        Type::Named(n) if n == "bool" => Some(ScalarKind::Bool),
        _ => None,
    }
}

fn numeric(kind: ScalarKind) -> bool {
    matches!(kind, ScalarKind::Int | ScalarKind::Float)
}

fn all_numsig(f: &FnDef) -> bool {
    !f.is_method
        && f.params
            .iter()
            .all(|p| scalar_type(&p.ty).is_some_and(numeric))
        && scalar_type(&f.ret).is_some_and(numeric)
}

pub fn mir_eligible(f: &FnDef, info: &IntInfo) -> bool {
    let _ = info;
    all_numsig(f) && body_ok(f, None)
}

fn body_ok(f: &FnDef, sigs: Option<&SigMap>) -> bool {
    let ret = match scalar_type(&f.ret) {
        Some(kind) if numeric(kind) => kind,
        _ => return false,
    };
    let params: HashMap<String, ScalarKind> = f
        .params
        .iter()
        .filter_map(|p| scalar_type(&p.ty).map(|kind| (p.name.clone(), kind)))
        .collect();
    let mut vars = params.clone();
    stmt_block_ok(&f.body, &mut vars, sigs, &f.name, ret, &params, false)
}

fn stmt_block_ok(
    body: &[Stmt],
    vars: &mut HashMap<String, ScalarKind>,
    sigs: Option<&SigMap>,
    current_fn: &str,
    ret: ScalarKind,
    params: &HashMap<String, ScalarKind>,
    in_loop: bool,
) -> bool {
    body.iter()
        .all(|s| stmt_ok_with_env(s, vars, sigs, current_fn, ret, params, in_loop))
}

fn stmt_ok_with_env(
    s: &Stmt,
    vars: &mut HashMap<String, ScalarKind>,
    sigs: Option<&SigMap>,
    current_fn: &str,
    ret: ScalarKind,
    params: &HashMap<String, ScalarKind>,
    in_loop: bool,
) -> bool {
    match s {
        Stmt::Let {
            name, ty, value, ..
        } => {
            let Some(kind) = expr_kind(value, vars, sigs, current_fn, ret, params) else {
                return false;
            };
            if !matches!(ty, Type::Unknown) && scalar_type(ty) != Some(kind) {
                return false;
            }
            vars.insert(name.clone(), kind);
            true
        }
        Stmt::Assign { target, value } => {
            let Expr::Ident(name) = target else {
                return false;
            };
            let Some(old_kind) = vars.get(name).copied() else {
                return false;
            };
            expr_kind(value, vars, sigs, current_fn, ret, params) == Some(old_kind)
        }
        Stmt::ExprStmt(e) => expr_kind(e, vars, sigs, current_fn, ret, params).is_some_and(numeric),
        Stmt::Return(Some(e)) => expr_kind(e, vars, sigs, current_fn, ret, params) == Some(ret),
        Stmt::Return(None) | Stmt::Yield(_) => false,
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            if expr_kind(cond, vars, sigs, current_fn, ret, params) != Some(ScalarKind::Bool) {
                return false;
            }
            let mut branch = vars.clone();
            if !stmt_block_ok(then, &mut branch, sigs, current_fn, ret, params, in_loop) {
                return false;
            }
            for (c, b) in elifs {
                if expr_kind(c, vars, sigs, current_fn, ret, params) != Some(ScalarKind::Bool)
                    || !stmt_block_ok(b, &mut vars.clone(), sigs, current_fn, ret, params, in_loop)
                {
                    return false;
                }
            }
            if let Some(body) = els {
                if !stmt_block_ok(
                    body,
                    &mut vars.clone(),
                    sigs,
                    current_fn,
                    ret,
                    params,
                    in_loop,
                ) {
                    return false;
                }
            }
            true
        }
        Stmt::While { cond, body } => {
            expr_kind(cond, vars, sigs, current_fn, ret, params) == Some(ScalarKind::Bool)
                && stmt_block_ok(body, &mut vars.clone(), sigs, current_fn, ret, params, true)
        }

        Stmt::For { var, iter, body } => {
            let Expr::Range { lo, hi } = iter else {
                return false;
            };
            if expr_kind(lo, vars, sigs, current_fn, ret, params) != Some(ScalarKind::Int)
                || expr_kind(hi, vars, sigs, current_fn, ret, params) != Some(ScalarKind::Int)
            {
                return false;
            }
            let mut loop_vars = vars.clone();
            loop_vars.insert(var.clone(), ScalarKind::Int);
            stmt_block_ok(body, &mut loop_vars, sigs, current_fn, ret, params, true)
        }

        Stmt::Try { .. }
        | Stmt::Unsafe(_)
        | Stmt::Defer(_)
        | Stmt::ErrDefer(_)
        | Stmt::DerefAssign { .. }
        | Stmt::Raise(_) => false,
        Stmt::Break | Stmt::Continue => in_loop,
        Stmt::SrcLine(_) => true,
    }
}

fn expr_kind(
    e: &Expr,
    vars: &HashMap<String, ScalarKind>,
    sigs: Option<&SigMap>,
    current_fn: &str,
    ret: ScalarKind,
    params: &HashMap<String, ScalarKind>,
) -> Option<ScalarKind> {
    match e {
        Expr::Int(_) => Some(ScalarKind::Int),
        Expr::Float(_) => Some(ScalarKind::Float),
        Expr::Bool(_) => Some(ScalarKind::Bool),
        Expr::Ident(name) => vars.get(name).copied(),
        Expr::Unary { op, expr } => match op {
            UnOp::Not => (expr_kind(expr, vars, sigs, current_fn, ret, params)
                == Some(ScalarKind::Bool))
            .then_some(ScalarKind::Bool),
            UnOp::BitNot => None,
            UnOp::Neg => {
                expr_kind(expr, vars, sigs, current_fn, ret, params).filter(|kind| numeric(*kind))
            }
        },
        Expr::Binary { op, lhs, rhs } => {
            let lhs = expr_kind(lhs, vars, sigs, current_fn, ret, params)?;
            let rhs = expr_kind(rhs, vars, sigs, current_fn, ret, params)?;
            match op {
                BinOp::And | BinOp::Or if lhs == ScalarKind::Bool && rhs == ScalarKind::Bool => {
                    Some(ScalarKind::Bool)
                }
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                    if numeric(lhs) && numeric(rhs) =>
                {
                    Some(ScalarKind::Bool)
                }
                BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::Div
                    if numeric(lhs) && numeric(rhs) =>
                {
                    Some(if lhs == ScalarKind::Float || rhs == ScalarKind::Float {
                        ScalarKind::Float
                    } else {
                        ScalarKind::Int
                    })
                }
                BinOp::Mod if lhs == ScalarKind::Int && rhs == ScalarKind::Int => {
                    Some(ScalarKind::Int)
                }
                _ => None,
            }
        }

        Expr::Method { .. } if !vars.contains_key("math") => {
            let (_, a, b) = crate::types::wrapping_math(e)?;
            let int = |x| expr_kind(x, vars, sigs, current_fn, ret, params) == Some(ScalarKind::Int);
            (int(a) && int(b)).then_some(ScalarKind::Int)
        }

        Expr::Call { callee, args } => {
            let Expr::Ident(name) = &**callee else {
                return None;
            };
            if let Some(sigs) = sigs {
                if !sigs.raw_compatible(name, args.len())
                    || !args.iter().all(|a| {
                        expr_kind(a, vars, Some(sigs), current_fn, ret, params)
                            == Some(ScalarKind::Int)
                    })
                {
                    return None;
                }
                Some(ScalarKind::Int)
            } else {
                if name != current_fn
                    || args.len() != params.len()
                    || !args.iter().zip(params.values()).all(|(a, expected)| {
                        expr_kind(a, vars, sigs, current_fn, ret, params) == Some(*expected)
                    })
                {
                    return None;
                }
                Some(ret)
            }
        }
        Expr::IfElse { cond, then, els } => {
            if expr_kind(cond, vars, sigs, current_fn, ret, params) != Some(ScalarKind::Bool) {
                return None;
            }
            let then = expr_kind(then, vars, sigs, current_fn, ret, params)?;
            let els = expr_kind(els, vars, sigs, current_fn, ret, params)?;
            if then == els {
                Some(then)
            } else if numeric(then) && numeric(els) {
                // Mixed int/float branches would join raw bits in the phi and
                // reinterpret an int as a double; only the generic (value-based)
                // backends handle the mix correctly, so refuse MIR eligibility.
                None
            } else {
                None
            }
        }

        _ => None,
    }
}

pub type Vreg = u32;

pub type BlockId = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Val {
    IntConst(i64),

    FloatConst(u64),

    Vreg(Vreg),

    Param(u32),
}

impl Val {
    pub fn float(x: f64) -> Val {
        Val::FloatConst(x.to_bits())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinKind {
    IAdd,
    ISub,
    IMul,

    DivConst(i64),

    ModConst(i64),

    IDiv,

    IMod,
    FAdd,
    FSub,
    FMul,
    FDiv,
    IEq,
    INe,
    ILt,
    ILe,
    IGt,
    IGe,
    FEq,
    FNe,
    FLt,
    FLe,
    FGt,
    FGe,
}

impl BinKind {
    pub fn is_cmp(self) -> bool {
        use BinKind::*;
        matches!(
            self,
            IEq | INe | ILt | ILe | IGt | IGe | FEq | FNe | FLt | FLe | FGt | FGe
        )
    }

    pub fn is_float(self) -> bool {
        use BinKind::*;
        matches!(
            self,
            FAdd | FSub | FMul | FDiv | FEq | FNe | FLt | FLe | FGt | FGe
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnKind {
    INeg,
    FNeg,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inst {
    Bin {
        dst: Vreg,
        op: BinKind,
        a: Val,
        b: Val,
        wrap: bool,
    },

    Un {
        dst: Vreg,
        op: UnKind,
        a: Val,
        wrap: bool,
    },

    Move {
        dst: Vreg,
        src: Val,
    },

    Call {
        dst: Vreg,
        callee: String,
        args: Vec<Val>,
        is_float: bool,
    },

    Ret(Option<Val>),

    Br {
        cond: Val,
        t: BlockId,
        f: BlockId,
    },

    Jmp(BlockId),

    Phi {
        dst: Vreg,
        srcs: Vec<(BlockId, Val)>,
    },
}

impl Inst {
    pub fn def(&self) -> Option<Vreg> {
        match self {
            Inst::Bin { dst, .. }
            | Inst::Un { dst, .. }
            | Inst::Move { dst, .. }
            | Inst::Call { dst, .. }
            | Inst::Phi { dst, .. } => Some(*dst),
            Inst::Ret(_) | Inst::Br { .. } | Inst::Jmp(_) => None,
        }
    }

    pub fn is_terminator(&self) -> bool {
        matches!(self, Inst::Ret(_) | Inst::Br { .. } | Inst::Jmp(_))
    }

    pub fn uses(&self) -> Vec<Vreg> {
        let mut v = Vec::new();
        let mut push = |val: &Val| {
            if let Val::Vreg(r) = val {
                v.push(*r);
            }
        };
        match self {
            Inst::Bin { a, b, .. } => {
                push(a);
                push(b);
            }
            Inst::Un { a, .. } => push(a),
            Inst::Move { src, .. } => push(src),
            Inst::Call { args, .. } => args.iter().for_each(&mut push),
            Inst::Ret(Some(val)) => push(val),
            Inst::Br { cond, .. } => push(cond),
            Inst::Ret(None) | Inst::Jmp(_) | Inst::Phi { .. } => {}
        }
        v
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub id: BlockId,
    pub insts: Vec<Inst>,
}

impl Block {
    pub fn new(id: BlockId) -> Block {
        Block {
            id,
            insts: Vec::new(),
        }
    }

    pub fn terminator(&self) -> Option<&Inst> {
        self.insts.last().filter(|i| i.is_terminator())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MirFn {
    pub name: String,
    pub n_params: u32,

    pub param_float: Vec<bool>,
    pub ret_float: bool,
    pub entry: BlockId,
    pub blocks: Vec<Block>,
    pub next_vreg: Vreg,

    pub fault_lines: HashMap<Vreg, u32>,
}

impl MirFn {
    pub fn new(name: impl Into<String>, param_float: Vec<bool>, ret_float: bool) -> MirFn {
        let n_params = param_float.len() as u32;
        MirFn {
            name: name.into(),
            n_params,
            param_float,
            ret_float,
            entry: 0,
            blocks: Vec::new(),
            next_vreg: 0,
            fault_lines: std::collections::HashMap::new(),
        }
    }

    pub fn fresh_vreg(&mut self) -> Vreg {
        let v = self.next_vreg;
        self.next_vreg += 1;
        v
    }

    pub fn new_block(&mut self) -> BlockId {
        let id = self.blocks.len() as BlockId;
        self.blocks.push(Block::new(id));
        id
    }

    pub fn block_mut(&mut self, id: BlockId) -> &mut Block {
        &mut self.blocks[id as usize]
    }

    pub fn block(&self, id: BlockId) -> &Block {
        &self.blocks[id as usize]
    }

    // Structural SSA invariants the backends rely on: every block ends in
    // exactly one terminator, phis come first, and all branch targets exist.
    pub fn validate(&self) -> Result<(), String> {
        if self.blocks.is_empty() {
            return Err("function has no blocks".into());
        }
        if self.entry as usize >= self.blocks.len() {
            return Err("entry block out of range".into());
        }
        let n = self.blocks.len() as BlockId;
        for b in &self.blocks {
            match b.insts.last() {
                Some(i) if i.is_terminator() => {}
                _ => return Err(format!("block {} does not end in a terminator", b.id)),
            }

            let term_count = b.insts.iter().filter(|i| i.is_terminator()).count();
            if term_count != 1 {
                return Err(format!(
                    "block {} has {} terminators (want 1)",
                    b.id, term_count
                ));
            }

            let mut seen_nonphi = false;
            for i in &b.insts {
                match i {
                    Inst::Phi { .. } => {
                        if seen_nonphi {
                            return Err(format!("block {} has a phi after a non-phi", b.id));
                        }
                    }
                    _ => seen_nonphi = true,
                }
            }

            for i in &b.insts {
                match i {
                    Inst::Br { t, f, .. } if *t >= n || *f >= n => {
                        return Err(format!("block {} branches out of range", b.id));
                    }
                    Inst::Jmp(t) if *t >= n => {
                        return Err(format!("block {} jumps out of range", b.id));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dom {
    Int,
    Float,
}

impl Dom {
    fn is_float(self) -> bool {
        self == Dom::Float
    }
}

#[derive(Default)]
pub struct SigMap {
    pub ret_float: HashMap<String, bool>,
    pub arity: HashMap<String, usize>,
    pub raw_int: std::collections::HashSet<String>,
}

impl SigMap {
    pub fn from_program(prog: &crate::ast::Program) -> SigMap {
        Self::build(prog, None)
    }

    pub fn from_program_with_info(prog: &crate::ast::Program, info: &IntInfo) -> SigMap {
        Self::build(prog, Some(info))
    }

    fn build(prog: &crate::ast::Program, info: Option<&IntInfo>) -> SigMap {
        let mut m = SigMap::default();
        for it in prog {
            if let crate::ast::Item::Fn(f) = it {
                if !f.is_method {
                    m.arity.insert(f.name.clone(), f.params.len());
                    if let crate::ast::Type::Named(n) = &f.ret {
                        if n == "f64" {
                            m.ret_float.insert(f.name.clone(), true);
                        } else if n == "i64" {
                            m.ret_float.insert(f.name.clone(), false);
                        }
                    }
                    let declared_raw = !f.params.is_empty()
                        && matches!(&f.ret, crate::ast::Type::Named(n) if n == "i64")
                        && f.params
                            .iter()
                            .all(|p| matches!(&p.ty, crate::ast::Type::Named(n) if n == "i64"));
                    let raw = match info {
                        Some(info) => {
                            !f.params.is_empty()
                                && info.int_ret.contains(&f.name)
                                && f.params.iter().all(|p| info.is_ivar(&f.name, &p.name))
                        }
                        None => declared_raw,
                    };
                    if raw {
                        m.raw_int.insert(f.name.clone());
                    }
                }
            }
        }
        m
    }

    pub fn raw_compatible(&self, name: &str, nargs: usize) -> bool {
        self.raw_int.contains(name) && self.arity.get(name) == Some(&nargs)
    }
}

pub fn mir_eligible_with_sigs(f: &FnDef, info: &IntInfo, sigs: &SigMap) -> bool {
    let _ = info;
    all_numsig(f) && body_ok(f, Some(sigs))
}

impl<'a> Lowerer<'a> {
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loc {
    Reg(&'static str),

    Spill,
}

#[derive(Debug, Clone, Default)]
pub struct RegAlloc {
    pub loc: std::collections::HashMap<Vreg, Loc>,

    pub saved_regs: Vec<&'static str>,
}

impl RegAlloc {
    pub fn reg_of(&self, v: Vreg) -> Option<&'static str> {
        match self.loc.get(&v) {
            Some(Loc::Reg(r)) => Some(*r),
            _ => None,
        }
    }
}

// Caller-saved (volatile) registers: free across calls, so prefer them for
// short-lived values that never span a call.
const MIR_VOLATILE: [&str; 4] = ["r8", "r9", "r10", "r11"];

// Callee-saved registers: survive calls but the prologue must push/pop any we
// touch. We reserve these for values whose live range crosses a call.
const MIR_CALLEE: [&str; 5] = ["rbx", "r12", "r13", "r14", "r15"];

#[derive(Clone, Copy, Debug)]
struct Interval {
    vreg: Vreg,
    start: usize,
    end: usize,
    across_call: bool,
}

// Linear-scan allocator over a single flattened instruction numbering.
pub fn regalloc(mir: &MirFn) -> RegAlloc {
    use std::collections::{HashMap, HashSet};

    let order: Vec<BlockId> = mir.blocks.iter().map(|b| b.id).collect();
    let mut blk_range: HashMap<BlockId, (usize, usize)> = HashMap::new();
    let mut gidx = 0usize;
    let mut call_indices: Vec<usize> = Vec::new();
    for &bid in &order {
        let b = mir.block(bid);
        let start = gidx;
        for inst in &b.insts {
            if matches!(inst, Inst::Call { .. }) {
                call_indices.push(gidx);
            }
            gidx += 1;
        }
        blk_range.insert(bid, (start, gidx));
    }
    let n_idx = gidx;
    if n_idx == 0 {
        return RegAlloc::default();
    }

    let mut live_in: HashMap<BlockId, HashSet<Vreg>> = HashMap::new();
    let mut live_out: HashMap<BlockId, HashSet<Vreg>> = HashMap::new();
    for &bid in &order {
        live_in.insert(bid, HashSet::new());
        live_out.insert(bid, HashSet::new());
    }
    let succs = |bid: BlockId| -> Vec<BlockId> {
        match mir.block(bid).insts.last() {
            Some(Inst::Br { t, f, .. }) => vec![*t, *f],
            Some(Inst::Jmp(t)) => vec![*t],
            _ => vec![],
        }
    };
    // Phi operands count as uses on the corresponding incoming edge, not in the
    // successor block, so record them per (pred, succ) edge for liveness below.
    let mut edge_uses: HashMap<(BlockId, BlockId), HashSet<Vreg>> = HashMap::new();
    for &bid in &order {
        for inst in &mir.block(bid).insts {
            if let Inst::Phi { srcs, .. } = inst {
                for (pred, val) in srcs {
                    if let Val::Vreg(r) = val {
                        edge_uses.entry((*pred, bid)).or_default().insert(*r);
                    }
                }
            }
        }
    }

    let mut changed = true;
    while changed {
        changed = false;

        for &bid in order.iter().rev() {
            let mut new_out: HashSet<Vreg> = HashSet::new();
            for s in succs(bid) {
                // A successor's phi defs are not live into the edge: the value
                // arrives via the phi operand (edge_uses), not as a live-through.
                let phi_defs: HashSet<Vreg> = mir
                    .block(s)
                    .insts
                    .iter()
                    .filter_map(|i| match i {
                        Inst::Phi { dst, .. } => Some(*dst),
                        _ => None,
                    })
                    .collect();
                for v in live_in[&s].iter() {
                    if !phi_defs.contains(v) {
                        new_out.insert(*v);
                    }
                }
                if let Some(e) = edge_uses.get(&(bid, s)) {
                    for v in e {
                        new_out.insert(*v);
                    }
                }
            }

            let mut live = new_out.clone();
            for inst in mir.block(bid).insts.iter().rev() {
                if let Some(d) = inst.def() {
                    live.remove(&d);
                }
                for u in inst.uses() {
                    live.insert(u);
                }
            }
            let new_in = live;
            if new_out != live_out[&bid] {
                live_out.insert(bid, new_out);
                changed = true;
            }
            if new_in != live_in[&bid] {
                live_in.insert(bid, new_in);
                changed = true;
            }
        }
    }

    let mut iv: HashMap<Vreg, (usize, usize)> = HashMap::new();
    let note = |iv: &mut HashMap<Vreg, (usize, usize)>, v: Vreg, idx: usize| {
        iv.entry(v)
            .and_modify(|(s, e)| {
                if idx < *s {
                    *s = idx;
                }
                if idx > *e {
                    *e = idx;
                }
            })
            .or_insert((idx, idx));
    };
    let mut gi = 0usize;
    for &bid in &order {
        for inst in &mir.block(bid).insts {
            if let Some(d) = inst.def() {
                note(&mut iv, d, gi);
            }
            for u in inst.uses() {
                note(&mut iv, u, gi);
            }
            gi += 1;
        }
    }

    for &bid in &order {
        let (bs, be) = blk_range[&bid];
        let last = be.saturating_sub(1);
        for v in live_in[&bid].iter() {
            note(&mut iv, *v, bs);
        }
        for v in live_out[&bid].iter() {
            note(&mut iv, *v, last);
        }
    }

    let mut intervals: Vec<Interval> = iv
        .into_iter()
        .map(|(vreg, (start, end))| {
            // A value whose range covers any call site must outlive it, so it
            // needs a callee-saved register (volatiles are clobbered by calls).
            let across_call = call_indices.iter().any(|&c| start <= c && c <= end);
            Interval {
                vreg,
                start,
                end,
                across_call,
            }
        })
        .collect();
    intervals.sort_by_key(|i| i.start);

    let mut ra = RegAlloc::default();
    let mut callee_used: HashSet<&'static str> = HashSet::new();

    struct Active {
        end: usize,
        reg: &'static str,
        callee: bool,
    }
    let mut active: Vec<Active> = Vec::new();
    let mut free_vol: Vec<&'static str> = MIR_VOLATILE.to_vec();
    let mut free_cal: Vec<&'static str> = MIR_CALLEE.to_vec();

    for itv in &intervals {
        active.retain(|a| {
            if a.end < itv.start {
                if a.callee {
                    free_cal.push(a.reg);
                } else {
                    free_vol.push(a.reg);
                }
                false
            } else {
                true
            }
        });

        let reg = if itv.across_call {
            // Must survive a call: callee-saved only.
            free_cal.pop()
        } else {
            // Free across calls: take a volatile first, fall back to callee-saved.
            free_vol.pop().or_else(|| free_cal.pop())
        };

        match reg {
            Some(r) => {
                let callee = MIR_CALLEE.contains(&r);
                if callee {
                    callee_used.insert(r);
                }
                ra.loc.insert(itv.vreg, Loc::Reg(r));
                active.push(Active {
                    end: itv.end,
                    reg: r,
                    callee,
                });
            }
            None => {
                ra.loc.insert(itv.vreg, Loc::Spill);
            }
        }
    }

    ra.saved_regs = MIR_CALLEE
        .iter()
        .copied()
        .filter(|r| callee_used.contains(r))
        .collect();
    ra
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Item;
    use crate::{lexer, parser};

    fn parse_fn(src: &str) -> FnDef {
        let toks = lexer::Lexer::new(src).tokenize().expect("lex");
        let prog = parser::Parser::new(toks).parse_program().expect("parse");
        prog.into_iter()
            .find_map(|it| match it {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .expect("a fn")
    }

    #[test]
    fn eligible_fib() {
        let f = parse_fn(
            "fn fib(n: i64) -> i64:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n",
        );
        assert!(mir_eligible(&f, &IntInfo::default()));
    }

    #[test]
    fn raw_call_gate_rejects_nonraw_callee_and_bad_arity() {
        let toks = lexer::Lexer::new(
            "fn helper(x: i64) -> i64:\n    return x\n\
             fn caller(x: i64) -> i64:\n    return helper()\n",
        )
        .tokenize()
        .expect("lex");
        let prog = parser::Parser::new(toks).parse_program().expect("parse");
        let info = crate::types::analyze(&prog);
        let sigs = SigMap::from_program_with_info(&prog, &info);
        let caller = prog
            .iter()
            .find_map(|it| match it {
                Item::Fn(f) if f.name == "caller" => Some(f),
                _ => None,
            })
            .expect("caller");
        assert!(!mir_eligible_with_sigs(caller, &info, &sigs));

        let toks = lexer::Lexer::new("fn caller(x: i64) -> i64:\n    print(x)\n    return x\n")
            .tokenize()
            .expect("lex");
        let prog = parser::Parser::new(toks).parse_program().expect("parse");
        let info = crate::types::analyze(&prog);
        let sigs = SigMap::from_program_with_info(&prog, &info);
        let caller = prog
            .iter()
            .find_map(|it| match it {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .expect("caller");
        assert!(!mir_eligible_with_sigs(caller, &info, &sigs));
    }

    #[test]
    fn rangesum_ok() {
        let f = parse_fn(
            "fn s(n: i64) -> i64:\n    let t = 0\n    for i in 0..n:\n        t = t + i\n    return t\n",
        );
        assert!(mir_eligible(&f, &IntInfo::default()));
    }

    #[test]
    fn inelig_list() {
        let f = parse_fn("fn f(n: i64) -> i64:\n    let xs = [1, 2, 3]\n    return n\n");
        assert!(!mir_eligible(&f, &IntInfo::default()));
    }

    #[test]
    fn inelig_nonnum() {
        let f = parse_fn("fn f(s: str) -> i64:\n    return 1\n");
        assert!(!mir_eligible(&f, &IntInfo::default()));
    }

    #[test]
    fn inelig_unresolved_identifier() {
        let f = parse_fn("fn f(x: i64) -> i64:\n    return missing\n");
        assert!(!mir_eligible(&f, &IntInfo::default()));
    }

    #[test]
    fn inelig_bool_value_in_numeric_function() {
        let f = parse_fn("fn f(x: i64) -> i64:\n    return true\n");
        assert!(!mir_eligible(&f, &IntInfo::default()));
    }

    #[test]
    fn numeric_corpus_remains_mir_eligible() {
        let sources = [
            include_str!("../../tests/mir_corpus/01_fib.lm"),
            include_str!("../../tests/mir_corpus/02_arith.lm"),
            include_str!("../../tests/mir_corpus/03_control.lm"),
            include_str!("../../tests/mir_corpus/04_float.lm"),
            include_str!("../../tests/mir_corpus/05_regpressure.lm"),
            include_str!("../../tests/mir_corpus/06_recur_loop.lm"),
            include_str!("../../tests/mir_corpus/07_fib_heavy.lm"),
            include_str!("../../tests/mir_corpus/08_loop_heavy.lm"),
        ];
        for src in sources {
            let prog = crate::parse_program(src).expect("parse corpus");
            let info = crate::types::analyze(&prog);
            let sigs = SigMap::from_program_with_info(&prog, &info);
            for item in &prog {
                if let Item::Fn(f) = item {
                    if all_numsig(f) {
                        assert!(
                            mir_eligible_with_sigs(f, &info, &sigs),
                            "numeric corpus function rejected: {}",
                            f.name
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn inelig_forlist() {
        let f = parse_fn(
            "fn f(n: i64) -> i64:\n    let t = 0\n    for x in [1, 2]:\n        t = t + x\n    return t\n",
        );
        assert!(!mir_eligible(&f, &IntInfo::default()));
    }

    #[test]
    fn float_round() {
        assert_eq!(Val::float(1.5), Val::FloatConst(1.5f64.to_bits()));
        assert_eq!(Val::float(-0.0), Val::FloatConst(0x8000_0000_0000_0000));

        assert_ne!(Val::float(-0.0), Val::float(0.0));
    }

    #[test]
    fn binkind_classification() {
        assert!(BinKind::ILt.is_cmp() && !BinKind::IAdd.is_cmp());
        assert!(BinKind::FLt.is_cmp() && BinKind::FLt.is_float());
        assert!(BinKind::FAdd.is_float() && !BinKind::IAdd.is_float());

        assert!(!BinKind::DivConst(7).is_cmp() && !BinKind::DivConst(7).is_float());
    }

    #[test]
    fn def_term() {
        let bin = Inst::Bin {
            dst: 3,
            op: BinKind::IAdd,
            a: Val::Param(0),
            b: Val::IntConst(1),
            wrap: true,
        };
        assert_eq!(bin.def(), Some(3));
        assert!(!bin.is_terminator());

        let ret = Inst::Ret(Some(Val::Vreg(3)));
        assert_eq!(ret.def(), None);
        assert!(ret.is_terminator());

        assert!(Inst::Jmp(0).is_terminator());
        assert!(Inst::Br {
            cond: Val::Vreg(0),
            t: 1,
            f: 2
        }
        .is_terminator());
    }

    #[test]
    fn hand_add() {
        let mut f = MirFn::new("add", vec![false, false], false);
        let entry = f.new_block();
        assert_eq!(entry, 0);
        assert_eq!(f.entry, 0);
        let v = f.fresh_vreg();
        f.block_mut(entry).insts.push(Inst::Bin {
            dst: v,
            op: BinKind::IAdd,
            a: Val::Param(0),
            b: Val::Param(1),
            wrap: true,
        });
        f.block_mut(entry).insts.push(Inst::Ret(Some(Val::Vreg(v))));

        assert_eq!(f.n_params, 2);
        assert_eq!(f.blocks.len(), 1);
        assert_eq!(f.block(entry).insts.len(), 2);
        assert!(matches!(f.block(entry).terminator(), Some(Inst::Ret(_))));
        assert_eq!(f.validate(), Ok(()));

        let dbg = format!("{:?}", f.block(entry));
        assert!(dbg.contains("IAdd"));
        assert!(dbg.contains("Ret"));
    }

    #[test]
    fn loop_cfg() {
        let mut f = MirFn::new("loopy", vec![false], false);
        let entry = f.new_block();
        let header = f.new_block();
        let body = f.new_block();
        let exit = f.new_block();

        f.block_mut(entry).insts.push(Inst::Jmp(header));

        let iphi = f.fresh_vreg();
        let cmp = f.fresh_vreg();
        f.block_mut(header).insts.push(Inst::Phi {
            dst: iphi,
            srcs: vec![(entry, Val::IntConst(0)), (body, Val::Vreg(99))],
        });
        f.block_mut(header).insts.push(Inst::Bin {
            dst: cmp,
            op: BinKind::ILt,
            a: Val::Vreg(iphi),
            b: Val::Param(0),
            wrap: false,
        });
        f.block_mut(header).insts.push(Inst::Br {
            cond: Val::Vreg(cmp),
            t: body,
            f: exit,
        });

        let inext = f.fresh_vreg();
        f.block_mut(body).insts.push(Inst::Bin {
            dst: inext,
            op: BinKind::IAdd,
            a: Val::Vreg(iphi),
            b: Val::IntConst(1),
            wrap: true,
        });
        f.block_mut(body).insts.push(Inst::Jmp(header));

        f.block_mut(exit)
            .insts
            .push(Inst::Ret(Some(Val::IntConst(0))));

        assert_eq!(f.blocks.len(), 4);
        assert_eq!(f.validate(), Ok(()));
    }

    #[test]
    fn reject_open() {
        let mut f = MirFn::new("bad", vec![], false);
        let b = f.new_block();
        f.block_mut(b).insts.push(Inst::Move {
            dst: 0,
            src: Val::IntConst(1),
        });
        assert!(f.validate().is_err());
    }

    #[test]
    fn reject_latephi() {
        let mut f = MirFn::new("bad2", vec![], false);
        let b = f.new_block();
        f.block_mut(b).insts.push(Inst::Move {
            dst: 0,
            src: Val::IntConst(1),
        });
        f.block_mut(b).insts.push(Inst::Phi {
            dst: 1,
            srcs: vec![],
        });
        f.block_mut(b).insts.push(Inst::Ret(None));
        assert!(f.validate().is_err());
    }

    #[test]
    fn reject_oob() {
        let mut f = MirFn::new("bad3", vec![], false);
        let b = f.new_block();
        f.block_mut(b).insts.push(Inst::Jmp(99));
        assert!(f.validate().is_err());
    }

    fn lower(src: &str) -> MirFn {
        let toks = lexer::Lexer::new(src).tokenize().expect("lex");
        let prog = parser::Parser::new(toks).parse_program().expect("parse");
        let sigs = SigMap::from_program(&prog);
        let f = prog
            .iter()
            .find_map(|it| match it {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .expect("a fn");
        lower_fn(f, &sigs).expect("lowering succeeds")
    }

    fn count_phis(m: &MirFn) -> usize {
        m.blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| matches!(i, Inst::Phi { .. }))
            .count()
    }

    #[test]
    fn lower_add() {
        let m = lower("fn add(a: i64, b: i64) -> i64:\n    return a + b\n");
        assert!(m.validate().is_ok());
        assert_eq!(m.n_params, 2);
        assert!(!m.ret_float);
        assert_eq!(count_phis(&m), 0);

        let adds: Vec<_> = m
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| {
                matches!(
                    i,
                    Inst::Bin {
                        op: BinKind::IAdd,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(adds.len(), 1);
        if let Inst::Bin { a, b, wrap, .. } = adds[0] {
            assert_eq!(*a, Val::Param(0));
            assert_eq!(*b, Val::Param(1));
            assert!(*wrap, "integer add must carry the 48-bit wrap marker");
        }
    }

    #[test]
    fn float_add() {
        let m = lower("fn fadd(a: f64, b: f64) -> f64:\n    return a + b\n");
        assert!(m.ret_float);
        let has_fadd = m.blocks.iter().flat_map(|b| &b.insts).any(|i| {
            matches!(
                i,
                Inst::Bin {
                    op: BinKind::FAdd,
                    wrap: false,
                    ..
                }
            )
        });
        assert!(has_fadd, "float add must use FAdd with no wrap");
    }

    #[test]
    fn lower_fib() {
        let m = lower(
            "fn fib(n: i64) -> i64:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n",
        );
        assert!(m.validate().is_ok());

        let has_br = m
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .any(|i| matches!(i, Inst::Br { .. }));
        assert!(has_br);

        let calls: Vec<_> = m
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| matches!(i, Inst::Call { callee, .. } if callee == "fib"))
            .collect();
        assert_eq!(calls.len(), 2);

        let rets = m
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| matches!(i, Inst::Ret(_)))
            .count();
        assert!(rets >= 2);
    }

    #[test]
    fn range_phi() {
        let m = lower(
            "fn s(n: i64) -> i64:\n    let t = 0\n    for i in 0..n:\n        t = t + i\n    return t\n",
        );
        assert!(m.validate().is_ok());

        assert!(
            count_phis(&m) >= 2,
            "expected loop-carried phis for counter + accumulator, got {}",
            count_phis(&m)
        );

        let wrapped_adds = m
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| {
                matches!(
                    i,
                    Inst::Bin {
                        op: BinKind::IAdd,
                        wrap: true,
                        ..
                    }
                )
            })
            .count();
        assert!(wrapped_adds >= 2);
    }

    #[test]
    fn while_ok() {
        let m = lower(
            "fn countdown(n: i64) -> i64:\n    let acc = 0\n    while n > 0:\n        acc = acc + n\n        n = n - 1\n    return acc\n",
        );
        assert!(m.validate().is_ok());
        assert!(count_phis(&m) >= 1, "loop-carried vars need phis");
    }

    #[test]
    fn magic_div() {
        let m = lower("fn r(x: i64) -> i64:\n    return x % 7\n");
        let has_modconst = m.blocks.iter().flat_map(|b| &b.insts).any(|i| {
            matches!(
                i,
                Inst::Bin {
                    op: BinKind::ModConst(7),
                    ..
                }
            )
        });
        assert!(has_modconst, "constant modulo must use ModConst");
    }

    #[test]
    fn rt_idiv() {
        let m = lower("fn d(x: i64, y: i64) -> i64:\n    return x / y\n");
        let has_idiv = m.blocks.iter().flat_map(|b| &b.insts).any(|i| {
            matches!(
                i,
                Inst::Bin {
                    op: BinKind::IDiv,
                    ..
                }
            )
        });
        assert!(has_idiv);
    }

    #[test]
    fn ssa_onedef() {
        let srcs = [
            "fn add(a: i64, b: i64) -> i64:\n    return a + b\n",
            "fn fib(n: i64) -> i64:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n",
            "fn s(n: i64) -> i64:\n    let t = 0\n    for i in 0..n:\n        t = t + i\n    return t\n",
            "fn cd(n: i64) -> i64:\n    let acc = 0\n    while n > 0:\n        acc = acc + n\n        n = n - 1\n    return acc\n",
            "fn g(a: i64, b: i64) -> i64:\n    if a > 0 and b > 0:\n        return a + b\n    return 0\n",
            "fn nested(n: i64) -> i64:\n    let t = 0\n    for i in 0..n:\n        for j in 0..i:\n            t = t + j\n    return t\n",
        ];
        for src in srcs {
            let m = lower(src);
            assert!(m.validate().is_ok(), "validate failed for: {src}");
            let mut seen = std::collections::HashSet::new();
            for b in &m.blocks {
                for i in &b.insts {
                    if let Some(d) = i.def() {
                        assert!(seen.insert(d), "vreg v{d} defined more than once in: {src}");
                    }
                }
            }

            for b in &m.blocks {
                let pset: std::collections::HashSet<BlockId> = m
                    .blocks
                    .iter()
                    .filter(|p| {
                        p.insts.iter().any(|i| match i {
                            Inst::Br { t, f, .. } => *t == b.id || *f == b.id,
                            Inst::Jmp(t) => *t == b.id,
                            _ => false,
                        })
                    })
                    .map(|p| p.id)
                    .collect();
                for i in &b.insts {
                    if let Inst::Phi { srcs, .. } = i {
                        for (pb, _) in srcs {
                            assert!(
                                pset.contains(pb),
                                "phi in block {} names non-predecessor {} in: {src}",
                                b.id,
                                pb
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn regalloc_sound() {
        let srcs = [
            "fn add(a: i64, b: i64) -> i64:\n    return a + b\n",
            "fn fib(n: i64) -> i64:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n",
            "fn s(n: i64) -> i64:\n    let t = 0\n    for i in 0..n:\n        t = t + i\n    return t\n",
            "fn cd(n: i64) -> i64:\n    let acc = 0\n    while n > 0:\n        acc = acc + n\n        n = n - 1\n    return acc\n",
        ];
        for src in srcs {
            let m = lower(src);
            let ra = regalloc(&m);
            for b in &m.blocks {
                for i in &b.insts {
                    if let Some(d) = i.def() {
                        assert!(ra.loc.contains_key(&d), "vreg v{d} unassigned in: {src}");
                    }
                }
            }
            let assigned_callee: std::collections::HashSet<&str> = ra
                .loc
                .values()
                .filter_map(|l| match l {
                    Loc::Reg(r) if MIR_CALLEE.contains(r) => Some(*r),
                    _ => None,
                })
                .collect();
            let reported: std::collections::HashSet<&str> = ra.saved_regs.iter().copied().collect();
            assert_eq!(assigned_callee, reported, "callee set mismatch in: {src}");
        }
    }

    #[test]
    fn ra_callee() {
        let m = lower(
            "fn fib(n: i64) -> i64:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n",
        );
        let ra = regalloc(&m);
        assert!(
            !ra.saved_regs.is_empty(),
            "fib should park a cross-call value in a callee-saved register"
        );
    }

    #[test]
    fn ra_volatile() {
        let m = lower("fn add(a: i64, b: i64) -> i64:\n    return a + b\n");
        let ra = regalloc(&m);
        assert!(
            ra.saved_regs.is_empty(),
            "call-free fn should not need callee-saved registers"
        );
    }
}
