//! What a function body needs: registers, loops and allocation.

use super::*;

impl Codegen {
    pub(super) fn used_body(name: &str, body: &[Stmt]) -> bool {
        body.iter().any(|s| Self::used_stmt(name, s))
    }

    pub(super) fn body_assigns(name: &str, body: &[Stmt]) -> bool {
        body.iter().any(|s| Self::is_assigned(name, s))
    }

    /// Adds the variable of every `for` loop in `body` to `vars`.
    pub(super) fn loop_vars<'a>(body: &'a [Stmt], vars: &mut std::collections::BTreeSet<&'a str>) {
        for s in body {
            match s {
                Stmt::For { var, body, .. } => {
                    vars.insert(var);
                    Self::loop_vars(body, vars);
                }
                Stmt::While { body, .. }
                | Stmt::Unsafe(body)
                | Stmt::Defer(body)
                | Stmt::ErrDefer(body) => Self::loop_vars(body, vars),
                Stmt::If {
                    then, elifs, els, ..
                } => {
                    Self::loop_vars(then, vars);
                    for (_, b) in elifs {
                        Self::loop_vars(b, vars);
                    }
                    if let Some(b) = els {
                        Self::loop_vars(b, vars);
                    }
                }
                Stmt::Try {
                    body, catch_body, ..
                } => {
                    Self::loop_vars(body, vars);
                    Self::loop_vars(catch_body, vars);
                }
                _ => {}
            }
        }
    }

    /// Whether a loop in `body` binds `name` as its variable.
    pub(super) fn loop_binds(name: &str, body: &[Stmt]) -> bool {
        let mut vars = std::collections::BTreeSet::new();
        Self::loop_vars(body, &mut vars);
        vars.contains(name)
    }

    pub(super) fn is_assigned(name: &str, s: &Stmt) -> bool {
        match s {
            Stmt::Assign { target, .. } => matches!(target, Expr::Ident(n) if n == name),
            Stmt::Let { name: n, .. } => n == name,
            Stmt::If {
                then, elifs, els, ..
            } => {
                then.iter().any(|s| Self::is_assigned(name, s))
                    || elifs
                        .iter()
                        .any(|(_, b)| b.iter().any(|s| Self::is_assigned(name, s)))
                    || els
                        .as_ref()
                        .is_some_and(|b| b.iter().any(|s| Self::is_assigned(name, s)))
            }
            Stmt::While { body, .. } => body.iter().any(|s| Self::is_assigned(name, s)),

            Stmt::For { var, body, .. } => {
                var == name || body.iter().any(|s| Self::is_assigned(name, s))
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                body.iter().any(|s| Self::is_assigned(name, s))
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                catch_var == name
                    || Self::body_assigns(name, body)
                    || Self::body_assigns(name, catch_body)
            }
            _ => false,
        }
    }

    pub(super) fn used_stmt(name: &str, s: &Stmt) -> bool {
        Self::reads(name, s, true)
    }

    /// Whether `body` reads `name` outside the loops that bind it again. Such a
    /// read sees what an inner loop over `name` left behind.
    pub(super) fn reads_here(name: &str, body: &[Stmt]) -> bool {
        body.iter().any(|s| Self::reads(name, s, false))
    }

    /// `rebound` also counts reads inside loops whose variable is `name`.
    pub(super) fn reads(name: &str, s: &Stmt, rebound: bool) -> bool {
        match s {
            Stmt::Let { value, .. } => Self::used_expr(name, value),
            Stmt::Assign { target, value } => {
                Self::used_expr(name, target) || Self::used_expr(name, value)
            }
            Stmt::DerefAssign { ptr, value } => {
                Self::used_expr(name, ptr) || Self::used_expr(name, value)
            }
            Stmt::ExprStmt(e) => Self::used_expr(name, e),
            Stmt::Return(opt) => opt.as_ref().is_some_and(|e| Self::used_expr(name, e)),
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                Self::used_expr(name, cond)
                    || then.iter().any(|s| Self::reads(name, s, rebound))
                    || elifs.iter().any(|(c, b)| {
                        Self::used_expr(name, c) || b.iter().any(|s| Self::reads(name, s, rebound))
                    })
                    || els
                        .as_ref()
                        .is_some_and(|b| b.iter().any(|s| Self::reads(name, s, rebound)))
            }
            Stmt::While { cond, body } => {
                Self::used_expr(name, cond) || body.iter().any(|s| Self::reads(name, s, rebound))
            }
            Stmt::For { var, iter, body } => {
                Self::used_expr(name, iter)
                    || ((rebound || var != name)
                        && body.iter().any(|s| Self::reads(name, s, rebound)))
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                body.iter().any(|s| Self::reads(name, s, rebound))
                    || catch_body.iter().any(|s| Self::reads(name, s, rebound))
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                body.iter().any(|s| Self::reads(name, s, rebound))
            }
            Stmt::Raise(e) => Self::used_expr(name, e),
            Stmt::Yield(opt) => opt.as_ref().is_some_and(|e| Self::used_expr(name, e)),
            Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => false,
        }
    }

    pub(super) fn used_expr(name: &str, e: &Expr) -> bool {
        match e {
            Expr::Ident(n) => n == name,
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Str(_)
            | Expr::ByteStr(_)
            | Expr::Utf16Str(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Zeroed
            | Expr::SelfExpr => false,
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Await(expr)
            | Expr::Cast { expr, .. } => Self::used_expr(name, expr),
            Expr::InlineAsm { inputs, .. } => inputs.iter().any(|a| Self::used_expr(name, a)),
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => false,
            Expr::Binary { lhs, rhs, .. } => {
                Self::used_expr(name, lhs) || Self::used_expr(name, rhs)
            }
            Expr::Call { callee, args } => {
                Self::used_expr(name, callee) || args.iter().any(|a| Self::used_expr(name, a))
            }
            Expr::NamedCall { callee, args } => {
                Self::used_expr(name, callee) || args.iter().any(|(_, a)| Self::used_expr(name, a))
            }
            Expr::Field { obj, .. } => Self::used_expr(name, obj),
            Expr::Method { obj, args, .. } => {
                Self::used_expr(name, obj) || args.iter().any(|a| Self::used_expr(name, a))
            }
            Expr::List(xs) => xs.iter().any(|x| Self::used_expr(name, x)),
            Expr::Map(kvs) => kvs
                .iter()
                .any(|(k, v)| Self::used_expr(name, k) || Self::used_expr(name, v)),
            Expr::Range { lo, hi } => Self::used_expr(name, lo) || Self::used_expr(name, hi),
            Expr::IfElse { cond, then, els } => {
                Self::used_expr(name, cond)
                    || Self::used_expr(name, then)
                    || Self::used_expr(name, els)
            }
            Expr::ListComp {
                elem, iter, cond, ..
            } => {
                Self::used_expr(name, elem)
                    || Self::used_expr(name, iter)
                    || cond.as_ref().is_some_and(|c| Self::used_expr(name, c))
            }
            Expr::Index { obj, index } => {
                Self::used_expr(name, obj) || Self::used_expr(name, index)
            }
            Expr::Slice { obj, lo, hi } => {
                Self::used_expr(name, obj)
                    || lo.as_ref().is_some_and(|e| Self::used_expr(name, e))
                    || hi.as_ref().is_some_and(|e| Self::used_expr(name, e))
            }
            Expr::FStr(parts) => parts.iter().any(|p| match p {
                FStrPart::Expr(pe) => Self::used_expr(name, pe),
                _ => false,
            }),

            Expr::Lambda { body, .. } => body.iter().any(|s| Self::used_stmt(name, s)),
            Expr::Closure { captures, .. } => captures.iter().any(|c| Self::used_expr(name, c)),
            Expr::TypeApp { callee, .. } => Self::used_expr(name, callee),
        }
    }

    pub(super) fn faccum_safe(var: &str, body: &[Stmt]) -> bool {
        body.iter().all(|s| match s {
            Stmt::Assign {
                target: Expr::Ident(t),
                value,
            } if t == var => Self::frhs_safe(var, value),

            _ => !Self::used_stmt(var, s),
        })
    }

    // An int var is a safe register accumulator across a loop body when every use
    // either assigns it from an rhs that reads it only as a plain value (no escape)
    // or reads it without aliasing. Mirrors faccum_safe; var must be raw-int so its
    // slot holds an unboxed i64.
    /// Whether a loop may keep accumulators in registers. A raised error jumps
    /// to its handler and restores the registers saved at the `try`, so inside
    /// or around a `try` an update held only in a register would be lost.
    pub(super) fn may_promote(body: &[Stmt], ctx: &FnCtx) -> bool {
        ctx.try_depth == 0 && !crate::llvmgen::has_trybody(body)
    }

    pub(super) fn iaccum_safe(var: &str, body: &[Stmt]) -> bool {
        body.iter().all(|s| match s {
            Stmt::Assign {
                target: Expr::Ident(t),
                value,
            } if t == var => Self::irhs_safe(var, value),
            _ => !Self::used_stmt(var, s),
        })
    }

    pub(super) fn irhs_safe(var: &str, e: &Expr) -> bool {
        match e {
            Expr::Ident(_) => true,
            Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil => true,
            Expr::Unary { expr, .. } => Self::irhs_safe(var, expr),
            Expr::Binary { lhs, rhs, .. } => Self::irhs_safe(var, lhs) && Self::irhs_safe(var, rhs),
            Expr::Index { obj, index } => {
                // Reading an element is fine; the var must not appear inside the
                // receiver/index in a way that aliases it (it can be the index value).
                Self::irhs_safe(var, obj) && Self::irhs_safe(var, index)
            }
            other => !Self::used_expr(var, other),
        }
    }

    pub(super) fn frhs_safe(var: &str, e: &Expr) -> bool {
        match e {
            Expr::Ident(n) => {
                let _ = n;
                true
            }
            Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil => true,

            Expr::Unary { expr, .. } => Self::frhs_safe(var, expr),
            Expr::Binary { lhs, rhs, .. } => Self::frhs_safe(var, lhs) && Self::frhs_safe(var, rhs),

            other => !Self::used_expr(var, other),
        }
    }

    pub(super) fn take_xmm(&self, ctx: &mut FnCtx) -> Option<&'static str> {
        if !ctx.xmm_region || ctx.next_xmm >= XMM_POOL.len() {
            return None;
        }
        let reg = XMM_POOL[ctx.next_xmm];
        // The slots gen_impl reserved: rbp-16, rbp-32, ...
        let slot = -16 * (ctx.next_xmm as i32 + 1);
        ctx.next_xmm += 1;
        ctx.xmm_saves.push((reg, slot));
        Some(reg)
    }

    /// Whether `body` contains a `while` or `for` loop at any depth.
    pub(super) fn stmts_have_loop(body: &[Stmt]) -> bool {
        body.iter().any(|s| match s {
            Stmt::While { .. } | Stmt::For { .. } => true,
            Stmt::If {
                then, elifs, els, ..
            } => {
                Self::stmts_have_loop(then)
                    || elifs.iter().any(|(_, b)| Self::stmts_have_loop(b))
                    || els.as_deref().is_some_and(Self::stmts_have_loop)
            }
            Stmt::Try {
                body, catch_body, ..
            } => Self::stmts_have_loop(body) || Self::stmts_have_loop(catch_body),
            Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => Self::stmts_have_loop(b),
            Stmt::Let { .. }
            | Stmt::Assign { .. }
            | Stmt::DerefAssign { .. }
            | Stmt::ExprStmt(_)
            | Stmt::Return(_)
            | Stmt::Break
            | Stmt::Continue
            | Stmt::Raise(_)
            | Stmt::Yield(_)
            | Stmt::SrcLine(_) => false,
        })
    }

    pub(super) fn has_tailcall(body: &[Stmt], fname: &str) -> bool {
        body.iter().any(|s| Self::stmt_tailcall(s, fname))
    }

    // Peels a leading `if cond { return x }` guard off a raw function, emitting it
    // as a pre-prologue branch into registers (no frame/spill): the recursion
    // base-case fast path (e.g. fib(n) for n < 2). Returns asm plus statements consumed.
    pub(super) fn raw_base(&mut self, f: &FnDef, raw_abi: bool) -> Option<(String, usize)> {
        if !raw_abi {
            return None;
        }

        let mut idx = 0;
        if matches!(f.body.first(), Some(Stmt::SrcLine(_))) {
            idx = 1;
        }
        let if_stmt = f.body.get(idx)?;
        let (cond, then) = match if_stmt {
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } if elifs.is_empty() && els.is_none() => (cond, then),
            _ => return None,
        };

        let ret_expr = match then.as_slice() {
            [Stmt::Return(Some(e))] => e,
            [Stmt::SrcLine(_), Stmt::Return(Some(e))] => e,
            _ => return None,
        };

        let arg_regs = ["rcx", "rdx", "r8", "r9"];
        let param_reg = |name: &str| -> Option<&'static str> {
            f.params
                .iter()
                .position(|p| p.name == name)
                .filter(|&i| i < 4)
                .map(|i| arg_regs[i])
        };

        let ret_rax = |out: &mut String| -> bool {
            match ret_expr {
                Expr::Ident(n) => match param_reg(n) {
                    Some(r) => {
                        let _ = writeln!(out, "    mov rax, {r}");
                        true
                    }
                    None => false,
                },
                Expr::Int(v) => {
                    let _ = writeln!(out, "    mov rax, {v}");
                    true
                }
                _ => false,
            }
        };

        let (op, lhs, rhs) = match cond {
            Expr::Binary { op, lhs, rhs } if Self::is_cmpop(*op) => (*op, &**lhs, &**rhs),
            _ => return None,
        };

        let lhs_reg = match lhs {
            Expr::Ident(n) => param_reg(n)?,
            _ => return None,
        };

        let rhs_str = match rhs {
            Expr::Int(v) => {
                if *v >= i32::MIN as i64 && *v <= i32::MAX as i64 {
                    format!("{v}")
                } else {
                    return None;
                }
            }
            Expr::Ident(n) => param_reg(n)?.to_string(),
            _ => return None,
        };

        let skip = self.new_label("noskip");
        let jcc_false = Self::jcc_cfalse(op);
        let mut fast = String::new();
        let _ = writeln!(fast, "    cmp {lhs_reg}, {rhs_str}");
        let _ = writeln!(fast, "    {jcc_false} {skip}");
        if !ret_rax(&mut fast) {
            return None;
        }
        fast.push_str("    ret\n");
        let _ = writeln!(fast, "{skip}:");
        Some((fast, idx + 1))
    }

    pub(super) fn is_cmpop(op: BinOp) -> bool {
        matches!(
            op,
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
        )
    }

    pub(super) fn jcc_cfalse(op: BinOp) -> &'static str {
        match op {
            BinOp::Lt => "jge",
            BinOp::Le => "jg",
            BinOp::Gt => "jle",
            BinOp::Ge => "jl",
            BinOp::Eq => "jne",
            BinOp::Ne => "je",
            _ => unreachable!("jcc_cfalse on non-comparison"),
        }
    }

    pub(super) fn body_noalloc(body: &[Stmt]) -> bool {
        body.iter().all(Self::stmt_noalloc)
    }

    pub(super) fn stmt_noalloc(s: &Stmt) -> bool {
        match s {
            Stmt::Let { value, .. } => Self::expr_noalloc(value),
            Stmt::Assign { target, value } => {
                Self::expr_noalloc(target) && Self::expr_noalloc(value)
            }
            Stmt::DerefAssign { ptr, value } => {
                Self::expr_noalloc(ptr) && Self::expr_noalloc(value)
            }
            Stmt::ExprStmt(e) => Self::expr_noalloc(e),
            Stmt::Return(opt) => opt.as_ref().map(Self::expr_noalloc).unwrap_or(true),
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                Self::expr_noalloc(cond)
                    && then.iter().all(Self::stmt_noalloc)
                    && elifs
                        .iter()
                        .all(|(c, b)| Self::expr_noalloc(c) && b.iter().all(Self::stmt_noalloc))
                    && els
                        .as_ref()
                        .map(|b| b.iter().all(Self::stmt_noalloc))
                        .unwrap_or(true)
            }
            Stmt::While { cond, body } => {
                Self::expr_noalloc(cond) && body.iter().all(Self::stmt_noalloc)
            }
            Stmt::For { iter, body, .. } => {
                Self::expr_noalloc(iter) && body.iter().all(Self::stmt_noalloc)
            }
            Stmt::Try {
                body, catch_body, ..
            } => body.iter().all(Self::stmt_noalloc) && catch_body.iter().all(Self::stmt_noalloc),
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                body.iter().all(Self::stmt_noalloc)
            }

            Stmt::Raise(_) | Stmt::Yield(_) => false,
            Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => true,
        }
    }

    pub(super) fn expr_noalloc(e: &Expr) -> bool {
        match e {
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Ident(_)
            | Expr::SizeOf(_)
            | Expr::AlignOf(_)
            | Expr::OffsetOf { .. } => true,
            Expr::Unary { expr, .. } | Expr::Deref(expr) => Self::expr_noalloc(expr),
            Expr::Binary { lhs, rhs, .. } => Self::expr_noalloc(lhs) && Self::expr_noalloc(rhs),
            Expr::Range { lo, hi } => Self::expr_noalloc(lo) && Self::expr_noalloc(hi),
            Expr::IfElse { cond, then, els } => {
                Self::expr_noalloc(cond) && Self::expr_noalloc(then) && Self::expr_noalloc(els)
            }

            _ => false,
        }
    }

    pub(super) fn stmt_tailcall(s: &Stmt, fname: &str) -> bool {
        match s {
            Stmt::Return(Some(Expr::Call { callee, .. })) => {
                matches!(&**callee, Expr::Ident(n) if n == fname)
            }
            Stmt::If {
                then, elifs, els, ..
            } => {
                then.iter().any(|s| Self::stmt_tailcall(s, fname))
                    || elifs
                        .iter()
                        .any(|(_, b)| b.iter().any(|s| Self::stmt_tailcall(s, fname)))
                    || els
                        .as_ref()
                        .is_some_and(|b| b.iter().any(|s| Self::stmt_tailcall(s, fname)))
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                body.iter().any(|s| Self::stmt_tailcall(s, fname))
            }
            _ => false,
        }
    }
}
