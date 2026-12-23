//! Giving each `await` its own statement.
//!
//! The statement of an `await` runs before the one that holds it. What stands
//! to the left of the `await` must still run first, so it is moved to earlier
//! statements of its own.

use super::*;

impl Lowerer {
    // Hoists nested `Expr::Await` into flat `let #awN = await fut` statements so
    // `Expr::Await` only appears at top-level statement RHS/expr positions.
    pub(super) fn anf_hoist_block(&mut self, body: &mut Vec<Stmt>) {
        let old = std::mem::take(body);
        for mut st in old {
            self.anf_hoist_stmt(&mut st, body);
        }
    }

    pub(super) fn anf_hoist_stmt(&mut self, s: &mut Stmt, out: &mut Vec<Stmt>) {
        match s {
            Stmt::Let {
                name,
                mutable,
                ty,
                value,
            } => {
                if let Expr::Await(fut) = value {
                    self.anf_hoist_expr(fut, out);
                    out.push(Stmt::Let {
                        name: name.clone(),
                        mutable: *mutable,
                        ty: ty.clone(),
                        value: value.clone(),
                    });
                } else {
                    self.anf_hoist_expr(value, out);
                    out.push(Stmt::Let {
                        name: name.clone(),
                        mutable: *mutable,
                        ty: ty.clone(),
                        value: value.clone(),
                    });
                }
            }
            Stmt::Assign { target, value } => {
                if let Expr::Await(fut) = value {
                    self.anf_hoist_expr(fut, out);
                } else {
                    self.anf_hoist_expr(value, out);
                }
                // The value is computed first, then the target.
                if expr_has_await(target) {
                    self.spill(value, out);
                } else if matches!(value, Expr::Await(_)) && !matches!(target, Expr::Ident(_)) {
                    let tmp = self.fresh("__lm_aw");
                    let val = std::mem::replace(value, Expr::Ident(tmp.clone()));
                    out.push(Stmt::Let {
                        name: tmp,
                        mutable: false,
                        ty: Type::Unknown,
                        value: val,
                    });
                }
                self.anf_hoist_expr(target, out);
                out.push(Stmt::Assign {
                    target: target.clone(),
                    value: value.clone(),
                });
            }
            Stmt::DerefAssign { ptr, value } => {
                self.hoist_in_order(vec![&mut *ptr, &mut *value], out);
                out.push(Stmt::DerefAssign {
                    ptr: ptr.clone(),
                    value: value.clone(),
                });
            }
            Stmt::ExprStmt(e) => {
                if let Expr::Await(fut) = e {
                    self.anf_hoist_expr(fut, out);
                } else {
                    self.anf_hoist_expr(e, out);
                }
                out.push(Stmt::ExprStmt(e.clone()));
            }
            Stmt::Return(Some(e)) => {
                self.anf_hoist_expr(e, out);
                out.push(Stmt::Return(Some(e.clone())));
            }
            Stmt::Raise(e) => {
                self.anf_hoist_expr(e, out);
                out.push(Stmt::Raise(e.clone()));
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.anf_hoist_expr(cond, out);
                self.anf_hoist_block(then);
                let has_elif_await = elifs.iter().any(|(c, _)| expr_has_await(c));
                if has_elif_await {
                    let mut nested_els = els.take();
                    for (c, b) in elifs.drain(..).rev() {
                        self.anf_hoist_block(&mut { b.clone() });
                        let mut eb = b;
                        self.anf_hoist_block(&mut eb);
                        let inner_if = Stmt::If {
                            cond: c,
                            then: eb,
                            elifs: Vec::new(),
                            els: nested_els,
                        };
                        let mut wrapped = Vec::new();
                        self.anf_hoist_stmt(&mut inner_if.clone(), &mut wrapped);
                        nested_els = Some(wrapped);
                    }
                    out.push(Stmt::If {
                        cond: cond.clone(),
                        then: then.clone(),
                        elifs: Vec::new(),
                        els: nested_els,
                    });
                } else {
                    for (_, b) in elifs.iter_mut() {
                        self.anf_hoist_block(b);
                    }
                    if let Some(b) = els {
                        self.anf_hoist_block(b);
                    }
                    out.push(Stmt::If {
                        cond: cond.clone(),
                        then: then.clone(),
                        elifs: elifs.clone(),
                        els: els.clone(),
                    });
                }
            }
            Stmt::While { cond, body } => {
                self.anf_hoist_block(body);
                if expr_has_await(cond) {
                    let wc = self.fresh("__lm_wc");
                    let mut new_body = Vec::new();
                    let mut c_expr = cond.clone();
                    self.anf_hoist_expr(&mut c_expr, &mut new_body);
                    new_body.push(Stmt::Let {
                        name: wc.clone(),
                        mutable: false,
                        ty: Type::Unknown,
                        value: c_expr,
                    });
                    new_body.push(Stmt::If {
                        cond: Expr::Unary {
                            op: UnOp::Not,
                            expr: Box::new(Expr::Ident(wc)),
                        },
                        then: vec![Stmt::Break],
                        elifs: Vec::new(),
                        els: None,
                    });
                    new_body.append(body);
                    out.push(Stmt::While {
                        cond: Expr::Bool(true),
                        body: new_body,
                    });
                } else {
                    out.push(Stmt::While {
                        cond: cond.clone(),
                        body: body.clone(),
                    });
                }
            }
            Stmt::For { var, iter, body } => {
                self.anf_hoist_expr(iter, out);
                self.anf_hoist_block(body);
                out.push(Stmt::For {
                    var: var.clone(),
                    iter: iter.clone(),
                    body: body.clone(),
                });
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                self.anf_hoist_block(body);
                self.anf_hoist_block(catch_body);
                out.push(Stmt::Try {
                    body: body.clone(),
                    catch_var: catch_var.clone(),
                    catch_body: catch_body.clone(),
                });
            }
            Stmt::Unsafe(b) => {
                self.anf_hoist_block(b);
                out.push(Stmt::Unsafe(b.clone()));
            }
            Stmt::Defer(b) => {
                self.anf_hoist_block(b);
                out.push(Stmt::Defer(b.clone()));
            }
            Stmt::ErrDefer(b) => {
                self.anf_hoist_block(b);
                out.push(Stmt::ErrDefer(b.clone()));
            }
            other => out.push(other.clone()),
        }
    }

    pub(super) fn anf_hoist_expr(&mut self, e: &mut Expr, out: &mut Vec<Stmt>) {
        match e {
            Expr::Await(inner) => {
                self.anf_hoist_expr(inner, out);
                let tmp = self.fresh("__lm_aw");
                let awaited = std::mem::replace(e, Expr::Ident(tmp.clone()));
                out.push(Stmt::Let {
                    name: tmp,
                    mutable: false,
                    ty: Type::Unknown,
                    value: awaited,
                });
            }
            Expr::Binary {
                op: op @ (BinOp::And | BinOp::Or | BinOp::Coalesce),
                lhs,
                rhs,
            } if expr_has_await(rhs) => {
                self.anf_hoist_expr(lhs, out);
                let res = self.fresh("__lm_sc");
                let op = *op;
                let l_val = std::mem::replace(&mut **lhs, Expr::Nil);
                let l_name = self.fresh("__lm_scl");
                out.push(Stmt::Let {
                    name: l_name.clone(),
                    mutable: false,
                    ty: Type::Unknown,
                    value: l_val,
                });
                let init_val = match op {
                    BinOp::And => Expr::Bool(false),
                    BinOp::Or => Expr::Bool(true),
                    BinOp::Coalesce => Expr::Ident(l_name.clone()),
                    _ => unreachable!(),
                };
                out.push(Stmt::Let {
                    name: res.clone(),
                    mutable: true,
                    ty: Type::Unknown,
                    value: init_val,
                });
                let cond = match op {
                    BinOp::And => Expr::Ident(l_name),
                    BinOp::Or => Expr::Unary {
                        op: UnOp::Not,
                        expr: Box::new(Expr::Ident(l_name)),
                    },
                    BinOp::Coalesce => Expr::Binary {
                        op: BinOp::Eq,
                        lhs: Box::new(Expr::Ident(l_name)),
                        rhs: Box::new(Expr::Nil),
                    },
                    _ => unreachable!(),
                };
                let mut rhs_block = Vec::new();
                self.anf_hoist_expr(rhs, &mut rhs_block);
                rhs_block.push(Stmt::Assign {
                    target: Expr::Ident(res.clone()),
                    value: (**rhs).clone(),
                });
                out.push(Stmt::If {
                    cond,
                    then: rhs_block,
                    elifs: Vec::new(),
                    els: None,
                });
                *e = Expr::Ident(res);
            }
            Expr::IfElse { cond, then, els } if expr_has_await(then) || expr_has_await(els) => {
                self.anf_hoist_expr(cond, out);
                let res = self.fresh("__lm_tie");
                out.push(Stmt::Let {
                    name: res.clone(),
                    mutable: true,
                    ty: Type::Unknown,
                    value: Expr::Nil,
                });
                let mut then_b = Vec::new();
                self.anf_hoist_expr(then, &mut then_b);
                then_b.push(Stmt::Assign {
                    target: Expr::Ident(res.clone()),
                    value: (**then).clone(),
                });
                let mut els_b = Vec::new();
                self.anf_hoist_expr(els, &mut els_b);
                els_b.push(Stmt::Assign {
                    target: Expr::Ident(res.clone()),
                    value: (**els).clone(),
                });
                out.push(Stmt::If {
                    cond: (**cond).clone(),
                    then: then_b,
                    elifs: Vec::new(),
                    els: Some(els_b),
                });
                *e = Expr::Ident(res);
            }
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Cast { expr, .. }
            | Expr::TypeApp { callee: expr, .. }
            | Expr::Field { obj: expr, .. } => self.anf_hoist_expr(expr, out),
            Expr::InlineAsm { inputs, .. } => {
                for a in inputs.iter_mut() {
                    self.anf_hoist_expr(a, out);
                }
            }
            Expr::Binary { lhs, rhs, .. }
            | Expr::Range { lo: lhs, hi: rhs }
            | Expr::Index {
                obj: lhs,
                index: rhs,
            } => self.hoist_in_order(vec![&mut **lhs, &mut **rhs], out),
            Expr::Call { callee, args } if comprehensions::is_comprehension_call(callee) => {
                let awaits = matches!(&**callee, Expr::Lambda { body, .. }
                    if stmt_list_has_await(body));
                if awaits {
                    self.hoist_map_comprehension(e, out);
                } else {
                    self.hoist_in_order(args.iter_mut().collect(), out);
                }
            }
            Expr::Call { callee, args } => {
                let mut parts = vec![&mut **callee];
                parts.extend(args.iter_mut());
                self.hoist_in_order(parts, out);
            }
            Expr::NamedCall { callee, args } => {
                let mut parts = vec![&mut **callee];
                parts.extend(args.iter_mut().map(|(_, a)| a));
                self.hoist_in_order(parts, out);
            }
            Expr::Method { obj, args, .. } => {
                let mut parts = vec![&mut **obj];
                parts.extend(args.iter_mut());
                self.hoist_in_order(parts, out);
            }
            Expr::List(xs) => self.hoist_in_order(xs.iter_mut().collect(), out),
            Expr::Map(kvs) => {
                let parts = kvs.iter_mut().flat_map(|(k, v)| [k, v]).collect();
                self.hoist_in_order(parts, out);
            }
            Expr::IfElse { cond, then, els } => {
                self.anf_hoist_expr(cond, out);
                self.anf_hoist_expr(then, out);
                self.anf_hoist_expr(els, out);
            }
            Expr::Slice { obj, lo, hi } => {
                let mut parts = vec![&mut **obj];
                parts.extend(lo.iter_mut().chain(hi.iter_mut()).map(|b| &mut **b));
                self.hoist_in_order(parts, out);
            }
            Expr::FStr(fstr) => {
                let parts = fstr.iter_mut().filter_map(|p| match p {
                    FStrPart::Expr(pe) => Some(pe),
                    FStrPart::Lit(_) => None,
                });
                self.hoist_in_order(parts.collect(), out);
            }
            Expr::ListComp { .. } if expr_has_await(e) => self.hoist_list_comprehension(e, out),
            _ => {}
        }
    }

    /// Hoist the `await`s of `parts`, which run in this order. A part that
    /// stands before an `await` is computed before it.
    fn hoist_in_order(&mut self, parts: Vec<&mut Expr>, out: &mut Vec<Stmt>) {
        let last = parts.iter().rposition(|p| expr_has_await(p));
        for (i, part) in parts.into_iter().enumerate() {
            self.anf_hoist_expr(part, out);
            if last.is_some_and(|last| i < last) {
                self.spill(part, out);
            }
        }
    }

    /// Move `e` to a statement of its own, unless it gives the same value and
    /// does nothing at whatever time it runs.
    fn spill(&mut self, e: &mut Expr, out: &mut Vec<Stmt>) {
        let fixed = match e {
            Expr::Nil
            | Expr::Bool(_)
            | Expr::Int(_)
            | Expr::Float(_)
            | Expr::Str(_)
            | Expr::Lambda { .. }
            | Expr::TypeApp { .. }
            | Expr::Zeroed => true,
            // A local is out of reach of the awaited function. A name that is
            // no variable, such as a module or a function, must stay.
            Expr::Ident(name) => !self.mutable_statics.contains(name),
            _ => false,
        };
        if fixed {
            return;
        }
        let tmp = self.fresh("__lm_ord");
        let value = std::mem::replace(e, Expr::Ident(tmp.clone()));
        out.push(Stmt::Let {
            name: tmp,
            mutable: false,
            ty: Type::Unknown,
            value,
        });
    }
}
