//! AST optimizer for Lumen: small-function inlining, constant folding, dead-code
//! elimination, dead-SrcLine stripping, and a conservative common-subexpression
//! pass. Every transform must be semantics-preserving and produce the same
//! observable result under both backends, so folding mirrors interp's exact
//! arithmetic (48-bit wrap) and CSE only hoists provably side-effect-free atoms.

use crate::ast::*;

mod inline;
mod common;
mod walk;
mod native;
pub(crate) use inline::*;
use common::*;
use walk::*;
use native::*;

pub fn optimize_program(prog: &mut Program) {
    // Run the pass pipeline to a fixpoint: folds expose new inlines, inlines
    // expose new folds/const-prop/CSE/DCE. Each pass reports whether it mutated
    // the AST so convergence needs no O(AST) Debug-formatting snapshot.
    const MAX_ROUNDS: usize = 5;
    for _ in 0..MAX_ROUNDS {
        if !opt_round(prog) {
            break;
        }
    }
}

fn is_native_unboxed_fn(f: &FnDef) -> bool {
    f.has_attr("nogc") || f.has_attr("gpu") || f.has_attr("gpu_device") || f.abi.is_some()
}

fn opt_round(prog: &mut Program) -> bool {
    let mut changed = inline_program(prog);
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => {
                if const_prop_fn(f) {
                    changed = true;
                }
                if is_native_unboxed_fn(f) {
                    if opt_native_block(&mut f.body) {
                        changed = true;
                    }
                    if dce_block(&mut f.body) {
                        changed = true;
                    }
                    if strip_srclines_changed(&mut f.body) {
                        changed = true;
                    }
                    continue;
                }
                if opt_block(&mut f.body) {
                    changed = true;
                }
                if cse_function(f) {
                    changed = true;
                }
                if dce_block(&mut f.body) {
                    changed = true;
                }
                if strip_srclines_changed(&mut f.body) {
                    changed = true;
                }
            }
            Item::Struct(s) => {
                for m in s.methods.iter_mut() {
                    if const_prop_fn(m) {
                        changed = true;
                    }
                    if is_native_unboxed_fn(m) || s.repr_c {
                        if opt_native_block(&mut m.body) {
                            changed = true;
                        }
                        if dce_block(&mut m.body) {
                            changed = true;
                        }
                        if strip_srclines_changed(&mut m.body) {
                            changed = true;
                        }
                        continue;
                    }
                    if opt_block(&mut m.body) {
                        changed = true;
                    }
                    if cse_function(m) {
                        changed = true;
                    }
                    if dce_block(&mut m.body) {
                        changed = true;
                    }
                    if strip_srclines_changed(&mut m.body) {
                        changed = true;
                    }
                }
            }
            Item::Stmt(s) => {
                if opt_stmt(s) {
                    changed = true;
                }
            }
            Item::Const { .. }
            | Item::Static { .. }
            | Item::ExternBlock(_)
            | Item::Trait(_)
            | Item::Enum(_)
            | Item::TypeAlias { .. }
            | Item::Import(_) => {}
        }
    }

    let mut top: Vec<Stmt> = prog
        .iter()
        .filter_map(|it| {
            if let Item::Stmt(s) = it {
                Some(s.clone())
            } else {
                None
            }
        })
        .collect();
    if top.len() > 1 && dce_block(&mut top) {
        changed = true;

        // Rebuild the program instead of writing survivors back into the old
        // statement slots. The old loop left the slot count unchanged, so when
        // DCE removed a statement it duplicated the last survivor into every
        // trailing slot (LB-01: `let unused=42; print("A"); print("B")` -> A B B).
        let mut survivors = top.into_iter();
        let mut rebuilt = Vec::with_capacity(prog.len());
        for it in prog.drain(..) {
            match it {
                Item::Stmt(_) => {
                    if let Some(s) = survivors.next() {
                        rebuilt.push(Item::Stmt(s));
                    }
                }
                other => rebuilt.push(other),
            }
        }
        *prog = rebuilt;
    }

    if dce_functions(prog) {
        changed = true;
    }
    changed
}

fn opt_block(body: &mut Vec<Stmt>) -> bool {
    let mut changed = false;
    let mut out: Vec<Stmt> = Vec::with_capacity(body.len());
    for mut s in body.drain(..) {
        if opt_stmt(&mut s) {
            changed = true;
        }
        match s {
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => match resolve_if(&cond, &elifs) {
                IfPick::Block(which) => {
                    let chosen = pick_block(which, then, elifs, els);
                    out.extend(chosen);
                    changed = true;
                }

                IfPick::Unknown => out.push(Stmt::If {
                    cond,
                    then,
                    elifs,
                    els,
                }),
            },
            Stmt::While { cond, body } => {
                if matches!(cond, Expr::Bool(false)) {
                    changed = true;
                } else {
                    out.push(Stmt::While { cond, body });
                }
            }
            other => out.push(other),
        }
    }
    *body = out;
    changed
}

pub fn strip_srclines(body: &mut Vec<Stmt>) {
    strip_srclines_changed(body);
}

fn strip_srclines_changed(body: &mut Vec<Stmt>) -> bool {
    let mut changed = false;
    // Phase 1: recursively process nested blocks.
    for s in body.iter_mut() {
        match s {
            Stmt::If {
                then, elifs, els, ..
            } => {
                if strip_srclines_changed(then) {
                    changed = true;
                }
                for (_, b) in elifs.iter_mut() {
                    if strip_srclines_changed(b) {
                        changed = true;
                    }
                }
                if let Some(b) = els {
                    if strip_srclines_changed(b) {
                        changed = true;
                    }
                }
            }
            // Loop bodies keep their line markers, so a fault inside a loop
            // names its own statement. Natively a marker is one store; the
            // VM keeps lines in a side table and the markers cost nothing.
            // (Markers used to be hoisted out of loops, so every fault in a
            // loop reported the loop's first line.)
            Stmt::While { body: loop_body, .. } | Stmt::For { body: loop_body, .. } => {
                if strip_srclines_changed(loop_body) {
                    changed = true;
                }
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                if strip_srclines_changed(body) {
                    changed = true;
                }
                if strip_srclines_changed(catch_body) {
                    changed = true;
                }
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                if strip_srclines_changed(body) {
                    changed = true;
                }
            }
            _ => {}
        }
    }

    // Phase 2: drop dead SrcLine markers (those before non-faulting stmts).
    let mut out: Vec<Stmt> = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if let Stmt::SrcLine(_) = &body[i] {
            if i + 1 < body.len() && !can_fault(&body[i + 1]) {
                i += 1;
                changed = true;
                continue;
            }
        }
        out.push(body[i].clone());
        i += 1;
    }
    // Dedup consecutive identical SrcLines.
    let mut deduped: Vec<Stmt> = Vec::with_capacity(out.len());
    for s in out {
        if let Stmt::SrcLine(n) = &s {
            if let Some(Stmt::SrcLine(m)) = deduped.last() {
                if m == n {
                    changed = true;
                    continue;
                }
            }
        }
        deduped.push(s);
    }
    *body = deduped;
    changed
}

fn can_fault(s: &Stmt) -> bool {
    match s {
        Stmt::Let { value, .. } => may_fault(value),
        Stmt::Assign { target, value } => may_fault(target) || may_fault(value),
        Stmt::DerefAssign { .. } => true,
        Stmt::ExprStmt(e) => may_fault(e),
        Stmt::Return(opt) => opt.as_ref().map(may_fault).unwrap_or(false),

        Stmt::If { cond, then, elifs, els, .. } => {
            may_fault(cond)
                || elifs.iter().any(|(c, _)| may_fault(c))
                || block_can_fault(then)
                || elifs.iter().any(|(_, b)| block_can_fault(b))
                || els.as_ref().map(|b| block_can_fault(b)).unwrap_or(false)
        }
        // A loop can fault if its condition/iterator can fault OR any statement
        // in its body can fault. The body check is critical because the loop
        // may contain index operations, division, or other faulting expressions
        // - the SrcLine before the loop must be kept to attribute those faults.
        Stmt::While { cond, body, .. } => may_fault(cond) || block_can_fault(body),
        Stmt::For { iter, body, .. } => may_fault(iter) || block_can_fault(body),

        Stmt::Try { body, catch_body, .. } => block_can_fault(body) || block_can_fault(catch_body),
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => block_can_fault(body),
        Stmt::Raise(_) | Stmt::Yield(_) => true,
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => false,
    }
}

// Check if any statement in a block can fault (transitively). This is used
// by can_fault for loop/if bodies to ensure SrcLine markers before enclosing
// constructs are kept when inner statements could fault.
fn block_can_fault(body: &[Stmt]) -> bool {
    // Skip SrcLine markers - they don't fault and we don't want to follow them
    // recursively (a SrcLine before a faultable statement doesn't make the
    // SrcLine itself faultable).
    body.iter()
        .filter(|s| !matches!(s, Stmt::SrcLine(_)))
        .any(can_fault)
}

fn may_fault(e: &Expr) -> bool {
    match e {
        Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Nil | Expr::Str(_) => false,

        // Identifiers CAN fault: an undefined variable raises at runtime, and
        // we don't do name resolution in the optimizer, so treat every Ident
        // read as potentially faulting. This is conservative (keeps more
        // SrcLine markers) but correct - a dropped marker means the runtime
        // error would report the wrong (stale) source line or no line at all.
        Expr::Ident(_) | Expr::SelfExpr => true,
        Expr::Unary { op, expr } => match op {
            UnOp::Neg | UnOp::Not => may_fault(expr),
            UnOp::BitNot => true,
        },
        Expr::Deref(_) => true,
        // Every binary operator can fault: Div/Mod on zero, Add/Sub/Mul/etc.
        // on type mismatch ("unsupported operands"). We don't do static type
        // analysis in the optimizer, so conservatively return true. This
        // ensures SrcLine markers are kept for all binary expressions, so
        // runtime errors always report the correct source line.
        Expr::Binary { op: _, lhs: _, rhs: _ } => true,
        Expr::Range { lo, hi } => may_fault(lo) || may_fault(hi),
        Expr::IfElse { cond, then, els } => may_fault(cond) || may_fault(then) || may_fault(els),

        _ => true,
    }
}

enum IfWhich {
    Then,
    Elif(usize),
    Else,
}
enum IfPick {
    Block(IfWhich),
    Unknown,
}

fn resolve_if(cond: &Expr, elifs: &[(Expr, Vec<Stmt>)]) -> IfPick {
    match cond {
        Expr::Bool(true) => return IfPick::Block(IfWhich::Then),
        Expr::Bool(false) => {}
        _ => return IfPick::Unknown,
    }
    for (i, (c, _)) in elifs.iter().enumerate() {
        match c {
            Expr::Bool(true) => return IfPick::Block(IfWhich::Elif(i)),
            Expr::Bool(false) => continue,
            _ => return IfPick::Unknown,
        }
    }
    IfPick::Block(IfWhich::Else)
}

fn pick_block(
    which: IfWhich,
    then: Vec<Stmt>,
    elifs: Vec<(Expr, Vec<Stmt>)>,
    els: Option<Vec<Stmt>>,
) -> Vec<Stmt> {
    match which {
        IfWhich::Then => then,
        IfWhich::Elif(i) => elifs.into_iter().nth(i).unwrap().1,
        IfWhich::Else => els.unwrap_or_default(),
    }
}

fn opt_stmt(s: &mut Stmt) -> bool {
    match s {
        Stmt::Let { value, .. } => fold_here(value),
        Stmt::Assign { target, value } => fold_here(target) | fold_here(value),
        Stmt::DerefAssign { ptr, value } => fold_here(ptr) | fold_here(value),
        Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Raise(e) | Stmt::Yield(Some(e)) => {
            fold_here(e)
        }
        Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {
            false
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            let mut changed = fold_here(cond);
            if opt_block(then) {
                changed = true;
            }
            for (c, b) in elifs.iter_mut() {
                if fold_here(c) {
                    changed = true;
                }
                if opt_block(b) {
                    changed = true;
                }
            }
            if let Some(b) = els {
                if opt_block(b) {
                    changed = true;
                }
            }
            changed
        }
        Stmt::While { cond, body } => fold_here(cond) | opt_block(body),
        Stmt::For { iter, body, .. } => fold_here(iter) | opt_block(body),
        Stmt::Try {
            body, catch_body, ..
        } => opt_block(body) | opt_block(catch_body),
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => opt_block(body),
    }
}

fn fold_here(e: &mut Expr) -> bool {
    let mut changed = false;
    match e {
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. } => changed = fold_here(expr),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs.iter_mut() {
                changed |= fold_here(a);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            changed |= fold_here(lhs);
            changed |= fold_here(rhs);
        }
        Expr::Call { callee, args } => {
            changed |= fold_here(callee);
            for a in args.iter_mut() {
                changed |= fold_here(a);
            }
        }
        Expr::NamedCall { callee, args } => {
            changed |= fold_here(callee);
            for (_, a) in args.iter_mut() {
                changed |= fold_here(a);
            }
        }
        Expr::Method { obj, args, .. } => {
            changed |= fold_here(obj);
            for a in args.iter_mut() {
                changed |= fold_here(a);
            }
        }
        Expr::Field { obj, .. } => changed = fold_here(obj),
        Expr::Index { obj, index } => {
            changed |= fold_here(obj);
            changed |= fold_here(index);
        }
        Expr::List(xs) => {
            for x in xs.iter_mut() {
                changed |= fold_here(x);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs.iter_mut() {
                changed |= fold_here(k);
                changed |= fold_here(v);
            }
        }
        Expr::Range { lo, hi } => {
            changed |= fold_here(lo);
            changed |= fold_here(hi);
        }
        Expr::FStr(parts) => {
            for p in parts.iter_mut() {
                if let FStrPart::Expr(pe) = p {
                    changed |= fold_here(pe);
                }
            }
        }
        _ => {}
    }

    if let Some(folded) = try_fold(e) {
        *e = folded;
        changed = true;
    }
    changed
}

fn try_fold(e: &Expr) -> Option<Expr> {
    let folded = match e {
        Expr::Unary { op, expr } => match (op, &**expr) {
            (UnOp::Neg, Expr::Int(n)) => Some(Expr::Int(n.wrapping_neg())),
            (UnOp::Neg, Expr::Float(x)) => Some(Expr::Float(-x)),
            (UnOp::Not, Expr::Bool(b)) => Some(Expr::Bool(!b)),
            (UnOp::BitNot, Expr::Int(n)) => Some(Expr::Int(!*n)),
            _ => None,
        },
        Expr::Binary { op, lhs, rhs } => fold_binary(*op, lhs, rhs),
        _ => None,
    }?;
    // A host FPU can produce a signed NaN whose bits overlap a boxed pointer.
    // Fold to the same NaN that the native backends use for runtime results.
    if let Expr::Float(x) = &folded {
        if x.is_nan() {
            return Some(Expr::Float(f64::from_bits(LUMEN_CANON_NAN_BITS)));
        }
    }
    Some(folded)
}

fn fold_binary(op: BinOp, lhs: &Expr, rhs: &Expr) -> Option<Expr> {
    use BinOp::*;
    use Expr::*;

    let as_floats = |a: &Expr, b: &Expr| -> Option<(f64, f64)> {
        match (a, b) {
            (Float(x), Float(y)) => Some((*x, *y)),
            (Int(x), Float(y)) => Some((*x as f64, *y)),
            (Float(x), Int(y)) => Some((*x, *y as f64)),
            _ => None,
        }
    };

    match (op, lhs, rhs) {
        (Add, Int(a), Int(b)) => Some(Int(a.wrapping_add(*b))),
        (Sub, Int(a), Int(b)) => Some(Int(a.wrapping_sub(*b))),
        (Mul, Int(a), Int(b)) => Some(Int(a.wrapping_mul(*b))),
        (Div, Int(a), Int(b)) => {
            if *b == 0 {
                None
            } else {
                Some(Int(a.wrapping_div(*b)))
            }
        }
        (Mod, Int(a), Int(b)) => {
            if *b == 0 {
                None
            } else {
                Some(Int(a.wrapping_rem(*b)))
            }
        }
        (BitAnd, Int(a), Int(b)) => Some(Int(a & b)),
        (BitOr, Int(a), Int(b)) => Some(Int(a | b)),
        (BitXor, Int(a), Int(b)) => Some(Int(a ^ b)),
        (Shl, Int(a), Int(b)) => {
            if *b < 0 {
                None
            } else if *b >= 64 {
                Some(Int(0))
            } else {
                Some(Int(((*a as u64) << (*b as u32)) as i64))
            }
        }
        (Shr, Int(a), Int(b)) => {
            if *b < 0 {
                None
            } else if *b >= 64 {
                Some(Int(if *a < 0 { -1 } else { 0 }))
            } else {
                Some(Int(a >> (*b as u32)))
            }
        }

        (Pow, Int(a), Int(b)) => {
            if *b >= 0 {
                if *b > (1 << 20) {
                    // folding a huge exponent would hang the compiler; let the
                    // runtime loop instead
                    None
                } else {
                    let mut acc: i64 = 1;
                    let mut i: i64 = 0;
                    while i < *b {
                        acc = acc.wrapping_mul(*a);
                        i += 1;
                    }
                    Some(Int(acc))
                }
            } else {
                Some(Float((*a as f64).powf(*b as f64)))
            }
        }
        (Pow, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Float(a.powf(b)))
        }

        (Add, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Float(a + b))
        }
        (Sub, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Float(a - b))
        }
        (Mul, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Float(a * b))
        }
        (Div, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Float(a / b))
        }
        (Mod, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Float(a % b))
        }

        (Add, Str(a), Str(b)) => Some(Str(std::rc::Rc::new(format!("{}{}", a, b)))),

        (Eq, _, _) => lit_eq(lhs, rhs).map(Bool),
        (Ne, _, _) => lit_eq(lhs, rhs).map(|b| Bool(!b)),

        (Lt, Int(a), Int(b)) => Some(Bool(a < b)),
        (Le, Int(a), Int(b)) => Some(Bool(a <= b)),
        (Gt, Int(a), Int(b)) => Some(Bool(a > b)),
        (Ge, Int(a), Int(b)) => Some(Bool(a >= b)),

        (Lt, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Bool(a < b))
        }
        (Le, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Bool(a <= b))
        }
        (Gt, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Bool(a > b))
        }
        (Ge, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Bool(a >= b))
        }

        (Lt, Str(a), Str(b)) => Some(Bool(a < b)),
        (Le, Str(a), Str(b)) => Some(Bool(a <= b)),
        (Gt, Str(a), Str(b)) => Some(Bool(a > b)),
        (Ge, Str(a), Str(b)) => Some(Bool(a >= b)),

        (And, Bool(a), Bool(b)) => Some(Bool(*a && *b)),
        (Or, Bool(a), Bool(b)) => Some(Bool(*a || *b)),
        (Coalesce, Nil, _) => Some(rhs.clone()),
        (Coalesce, Int(_), _)
        | (Coalesce, Float(_), _)
        | (Coalesce, Str(_), _)
        | (Coalesce, Bool(_), _) => Some(lhs.clone()),

        _ => None,
    }
}

fn lit_eq(a: &Expr, b: &Expr) -> Option<bool> {
    use Expr::*;
    match (a, b) {
        (Int(x), Int(y)) => Some(x == y),
        (Float(x), Float(y)) => Some(x == y),
        (Str(x), Str(y)) => Some(x == y),
        (Bool(x), Bool(y)) => Some(x == y),
        (Nil, Nil) => Some(true),

        // Mixed int/float equality must COERCE, matching the interpreter
        // (values_eq) and the runtime (lumen_rt.c vals_eq): 1 == 1.0 is true.
        // Folding it to false changed program semantics (see plan/ISSUES.md OPT-1).
        (Int(x), Float(y)) => Some((*x as f64) == *y),
        (Float(x), Int(y)) => Some(*x == (*y as f64)),
        (
            Int(_) | Float(_) | Str(_) | Bool(_) | Nil,
            Int(_) | Float(_) | Str(_) | Bool(_) | Nil,
        ) => Some(false),
        _ => None,
    }
}

fn dce_block(body: &mut Vec<Stmt>) -> bool {
    // All statement blocks share a function frame. A declaration in a branch
    // can be read or assigned after that branch, or on the next iteration.
    let mut used = HashSet::new();
    collect_used(body, &mut used);
    remove_unused(body, &used)
}

fn remove_unused(body: &mut Vec<Stmt>, used: &HashSet<String>) -> bool {
    let mut changed = false;
    for s in body.iter_mut() {
        match s {
            Stmt::If {
                then, elifs, els, ..
            } => {
                changed |= remove_unused(then, used);
                for (_, b) in elifs.iter_mut() {
                    changed |= remove_unused(b, used);
                }
                if let Some(b) = els {
                    changed |= remove_unused(b, used);
                }
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } => {
                changed |= remove_unused(body, used);
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                changed |= remove_unused(body, used);
                changed |= remove_unused(catch_body, used);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                changed |= remove_unused(body, used);
            }
            _ => {}
        }
    }

    let before = body.len();
    body.retain(|s| !matches!(s, Stmt::Let { name, value, .. } if !used.contains(name) && is_removable(value)));
    changed || body.len() != before
}

fn is_removable(e: &Expr) -> bool {
    match e {
        Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil => true,

        // Identifier reads can fail (undefined names and `self` outside a method),
        // so DCE must preserve them even when their result is unused.
        Expr::Ident(_) | Expr::SelfExpr => false,
        Expr::List(xs) => xs.iter().all(is_removable),
        Expr::Map(kvs) => kvs.iter().all(|(k, v)| is_removable(k) && is_removable(v)),
        _ => false,
    }
}

fn collect_used(body: &[Stmt], used: &mut HashSet<String>) {
    fn expr(e: &Expr, used: &mut HashSet<String>) {
        walk_expr(e, &mut |part| {
            if let Expr::Ident(n) = part {
                used.insert(n.clone());
            }
        });
    }
    for s in body {
        match s {
            Stmt::Let { value, .. }
            | Stmt::ExprStmt(value)
            | Stmt::Return(Some(value))
            | Stmt::Raise(value)
            | Stmt::Yield(Some(value)) => expr(value, used),
            Stmt::Yield(None) => {}
            Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
                expr(target, used);
                expr(value, used);
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                expr(cond, used);
                collect_used(then, used);
                for (c, b) in elifs {
                    expr(c, used);
                    collect_used(b, used);
                }
                if let Some(b) = els {
                    collect_used(b, used);
                }
            }
            Stmt::While { cond, body }
            | Stmt::For {
                iter: cond, body, ..
            } => {
                expr(cond, used);
                collect_used(body, used);
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                collect_used(body, used);
                collect_used(catch_body, used);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                collect_used(body, used)
            }
            Stmt::Return(None) | Stmt::SrcLine(_) | Stmt::Break | Stmt::Continue => {}
        }
    }
}

use std::collections::HashMap;
use std::collections::HashSet;

fn backend_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn collect_assigns(s: &Stmt, out: &mut HashSet<String>) {
    match s {
        Stmt::Assign {
            target: Expr::Ident(n),
            ..
        } => {
            out.insert(n.clone());
        }
        Stmt::If {
            then, elifs, els, ..
        } => {
            for s in then {
                collect_assigns(s, out);
            }
            for (_, b) in elifs {
                for s in b {
                    collect_assigns(s, out);
                }
            }
            if let Some(b) = els {
                for s in b {
                    collect_assigns(s, out);
                }
            }
        }
        Stmt::While { body, .. } | Stmt::For { body, .. } => {
            for s in body {
                collect_assigns(s, out);
            }
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            for s in body {
                collect_assigns(s, out);
            }
            for s in catch_body {
                collect_assigns(s, out);
            }
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            for s in body {
                collect_assigns(s, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend_name(name: &str) -> String {
        name.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }

    #[test]
    fn dce_keeps_identifier_and_self_initializers() {
        let mut body = vec![
            Stmt::Let {
                name: "unused_missing".into(),
                mutable: false,
                ty: Type::Unknown,
                value: Expr::Ident("missing".into()),
            },
            Stmt::Let {
                name: "unused_self".into(),
                mutable: false,
                ty: Type::Unknown,
                value: Expr::SelfExpr,
            },
        ];
        dce_block(&mut body);
        assert_eq!(body.len(), 2);
    }

    #[test]
    fn cse_name_cannot_shadow_source_binding() {
        let mut prog = crate::parse_program(
            "fn f(x):\n    let _cse_0 = x + 99\n    return (x + 1) + (x + 1) + _cse_0\n",
        )
        .unwrap();
        optimize_program(&mut prog);
        let f = prog
            .iter()
            .find_map(|item| match item {
                Item::Fn(f) if f.name == "f" => Some(f),
                _ => None,
            })
            .unwrap();
        let names: Vec<&str> = f
            .body
            .iter()
            .filter_map(|stmt| match stmt {
                Stmt::Let { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names.iter().filter(|name| **name == "_cse_0").count(), 1);
        let generated = names
            .iter()
            .find(|name| name.starts_with("#cse_"))
            .expect("CSE should create a generated binding");
        assert_ne!(backend_name(generated), backend_name("_cse_0"));
    }

    #[test]
    fn constant_folding_uses_64bit_operands_and_keeps_zero_divisors() {
        let edge = 1i64 << 48;
        assert!(matches!(
            try_fold(&Expr::Binary {
                op: BinOp::Div,
                lhs: Box::new(Expr::Int(edge + 4)),
                rhs: Box::new(Expr::Int(2)),
            }),
            Some(Expr::Int(v)) if v == (1i64 << 47) + 2
        ));
        assert!(matches!(
            try_fold(&Expr::Binary {
                op: BinOp::Mod,
                lhs: Box::new(Expr::Int(edge + 4)),
                rhs: Box::new(Expr::Int(3)),
            }),
            Some(Expr::Int(v)) if v == (edge + 4) % 3
        ));
        assert!(matches!(
            try_fold(&Expr::Binary {
                op: BinOp::Div,
                lhs: Box::new(Expr::Int(1)),
                rhs: Box::new(Expr::Int(edge)),
            }),
            Some(Expr::Int(0))
        ));
        assert!(try_fold(&Expr::Binary {
            op: BinOp::Div,
            lhs: Box::new(Expr::Int(1)),
            rhs: Box::new(Expr::Int(0)),
        })
        .is_none());
        assert!(try_fold(&Expr::Binary {
            op: BinOp::Mod,
            lhs: Box::new(Expr::Int(1)),
            rhs: Box::new(Expr::Int(0)),
        })
        .is_none());
        assert!(matches!(
            try_fold(&Expr::Unary {
                op: UnOp::Neg,
                expr: Box::new(Expr::Int(1i64 << 47)),
            }),
            Some(Expr::Int(n)) if n == -(1i64 << 47)
        ));
    }

    #[test]
    fn mixed_int_float_equality_folds_with_coercion() {
        // OPT-1 regression: 1 == 1.0 must fold to true. The interpreter
        // (values_eq) and the runtime (lumen_rt.c vals_eq) both coerce, so the
        // old `Some(false)` fold changed program semantics under optimization.
        let fold_eq = |lhs: Expr, rhs: Expr| {
            try_fold(&Expr::Binary {
                op: BinOp::Eq,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            })
        };
        let fold_ne = |lhs: Expr, rhs: Expr| {
            try_fold(&Expr::Binary {
                op: BinOp::Ne,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            })
        };
        assert!(matches!(
            fold_eq(Expr::Int(1), Expr::Float(1.0)),
            Some(Expr::Bool(true))
        ));
        assert!(matches!(
            fold_eq(Expr::Float(1.0), Expr::Int(1)),
            Some(Expr::Bool(true))
        ));
        assert!(matches!(
            fold_eq(Expr::Int(1), Expr::Float(1.5)),
            Some(Expr::Bool(false))
        ));
        assert!(matches!(
            fold_eq(Expr::Float(2.5), Expr::Int(3)),
            Some(Expr::Bool(false))
        ));
        assert!(matches!(
            fold_ne(Expr::Int(1), Expr::Float(1.0)),
            Some(Expr::Bool(false))
        ));
        // Full 64-bit integers no longer wrap at 48 bits.
        let edge = 1i64 << 48;
        assert!(matches!(
            fold_eq(Expr::Int(edge), Expr::Float(0.0)),
            Some(Expr::Bool(false))
        ));
        assert!(matches!(
            fold_eq(Expr::Int(edge), Expr::Float(edge as f64)),
            Some(Expr::Bool(true))
        ));
    }

    #[test]
    fn native_opt_preserves_64bit_folds_prunes_dead_branch_and_inlines_nogc() {
        let big = 1i64 << 50; // exceeds 48-bit boxed range; @nogc keeps full 64-bit value
        let src = format!(
            "@nogc\n@inline\nfn sq_plus_one(x: i64) -> i64:\n    return x * x + 1\n\n\
             @nogc\nfn entry(v: i64) -> i64:\n    let k = {big} + 7\n    if false:\n        return 999\n    return sq_plus_one(v) + k * 1 + 0\n"
        );
        let mut prog = crate::parse_program(&src).unwrap();
        optimize_program(&mut prog);
        let dbg = format!("{prog:?}");
        assert!(dbg.contains(&format!("Int({})", big + 7)), "prog:\n{dbg}");
        assert!(!dbg.contains("Int(999)"), "prog still has Int(999):\n{dbg}");
        assert!(!dbg.contains("sq_plus_one(v)") && dbg.contains("Mul"), "prog:\n{dbg}");
    }
}
