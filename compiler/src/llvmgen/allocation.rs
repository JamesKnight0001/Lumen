//! Which code can allocate, and so needs a collector check.

use super::*;

impl LlvmGen {
    // GC safepoint: if allocs_since_gc >= 512 call collect. Roots: the MVP keeps
    // all live values in allocas, so the conservative C-stack scan still sees
    // them (the allocas live in this frame). Precise shadow-stack is the next
    // step (plan doc 03); this is correct because nothing is kept only in a
    // register across the call - allocas are memory.
    // Conservative: can running these stmts allocate heap (bump allocs_since_gc)?
    // Only heap objects (str/list/map/struct/closure) and calls allocate; unboxed
    // int/float arithmetic does not. Used to skip the GC poll in tight numeric
    // loops. Defaults to TRUE for anything uncertain (safe: an extra poll is fine).
    pub(super) fn stmts_alloc(&self, body: &[Stmt], ctx: &Ctx) -> bool {
        body.iter().any(|s| self.stmt_allocs(s, ctx))
    }

    pub(super) fn stmt_allocs(&self, s: &Stmt, ctx: &Ctx) -> bool {
        match s {
            Stmt::SrcLine(_) | Stmt::Break | Stmt::Continue => false,
            Stmt::Let { value, .. } => self.expr_allocs(value, ctx),
            Stmt::Assign { value, .. } => self.expr_allocs(value, ctx),
            Stmt::DerefAssign { ptr, value } => {
                self.expr_allocs(ptr, ctx) || self.expr_allocs(value, ctx)
            }
            Stmt::ExprStmt(e) => self.expr_allocs(e, ctx),
            Stmt::Return(Some(e)) => self.expr_allocs(e, ctx),
            Stmt::Return(None) => false,
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.expr_allocs(cond, ctx)
                    || self.stmts_alloc(then, ctx)
                    || elifs
                        .iter()
                        .any(|(c, b)| self.expr_allocs(c, ctx) || self.stmts_alloc(b, ctx))
                    || els.as_ref().is_some_and(|b| self.stmts_alloc(b, ctx))
            }
            // nested loops/try: assume they may allocate (keep their own polls)
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                self.stmts_alloc(body, ctx)
            }
            _ => true,
        }
    }

    pub(super) fn expr_allocs(&self, e: &Expr, ctx: &Ctx) -> bool {
        match e {
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Ident(_)
            | Expr::SelfExpr
            | Expr::SizeOf(_)
            | Expr::AlignOf(_)
            | Expr::OffsetOf { .. } => false,
            Expr::Unary { expr, .. } | Expr::Deref(expr) => self.expr_allocs(expr, ctx),
            Expr::Method { obj, args, .. }
                if matches!(&**obj, Expr::Ident(m) if m == "mem") =>
            {
                args.iter().any(|a| self.expr_allocs(a, ctx))
            }
            Expr::Binary { lhs, rhs, .. } => {
                // proven-numeric binops compute unboxed (no alloc); otherwise the
                // boxed path could be a string concat etc. -> assume it allocates.
                let numeric = (self.known_int(lhs, ctx) && self.known_int(rhs, ctx))
                    || (self.known_float(lhs, ctx) && self.known_float(rhs, ctx));
                !numeric || self.expr_allocs(lhs, ctx) || self.expr_allocs(rhs, ctx)
            }
            Expr::Index { obj, index } => {
                self.expr_allocs(obj, ctx) || self.expr_allocs(index, ctx)
            }
            Expr::Field { obj, .. } => self.expr_allocs(obj, ctx),
            // literals that build heap objects, calls, comprehensions, closures
            _ => true,
        }
    }

    pub(super) fn gc_poll(&mut self, out: &mut String) {
        self.need("lumen_gc_collect", "void @lumen_gc_collect()");
        if self.declared.insert("@lumen_allocs_since_gc".into()) {
            self.decls
                .push_str("@lumen_allocs_since_gc = external global i64\n");
        }
        let c = self.vreg();
        let _ = writeln!(out, "  {c} = load i64, ptr @lumen_allocs_since_gc");
        let hit = self.vreg();
        let _ = writeln!(out, "  {hit} = icmp sge i64 {c}, 512");
        let g = self.label("gc");
        let sk = self.label("gcskip");
        let _ = writeln!(out, "  br i1 {hit}, label %{g}, label %{sk}");
        let _ = writeln!(out, "{g}:");
        let _ = writeln!(out, "  call void @lumen_gc_collect()");
        let _ = writeln!(out, "  br label %{sk}");
        let _ = writeln!(out, "{sk}:");
    }
}
