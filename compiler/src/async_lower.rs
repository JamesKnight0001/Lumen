//! Stackless state-machine lowering for `async fn` / `await` and `yield` generators.
//!
//! Runs after `desugar::desugar_program` and before `lift::lift_program`:
//! - Functions whose body contains `Stmt::Yield` (and are not `async fn`) lower
//!   to a heap struct `#Gen_<name>` holding state, yielded value (`__val`), params,
//!   and locals, with `#step(self) -> bool`, `next(self)`, `done(self) -> bool`,
//!   `collect(self) -> list`, and `__iter__(self)`.
//! - `async fn` declarations (and methods) ANF-hoist all `Expr::Await` sub-expressions,
//!   lower control flow (including `try`/`catch` across `await`) to a CFG state machine
//!   in `#Fut_<name>` with `poll(self) -> bool`, `__done`, `__result`, `__error`, `__sub`.
//! - `async.<fn>(args)` calls rewrite to `#async_<fn>` runtime helpers backed by `#async`
//!   spawn queue hooks, `net.*`, and `time.*` so all 4 engines behave identically.

use crate::ast::*;
use crate::CompileError;
use std::collections::HashSet;

pub fn lower_program(prog: &mut Program) -> Result<(), CompileError> {
    lower_program_inner(prog).map_err(CompileError::Parse)
}

struct Lowerer {
    counter: usize,
    extra_items: Vec<Item>,
    uses_async: bool,
    has_generators: bool,
}

impl Lowerer {
    fn new() -> Self {
        Self {
            counter: 0,
            extra_items: Vec::new(),
            uses_async: false,
            has_generators: false,
        }
    }

    fn fresh(&mut self, prefix: &str) -> String {
        let id = self.counter;
        self.counter += 1;
        format!("{prefix}{id}")
    }
}

fn sanitize_sym(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn stmt_list_has_yield(stmts: &[Stmt]) -> bool {
    stmts.iter().any(stmt_has_yield)
}

fn stmt_has_yield(s: &Stmt) -> bool {
    match s {
        Stmt::Yield(_) => true,
        Stmt::If {
            then, elifs, els, ..
        } => {
            stmt_list_has_yield(then)
                || elifs.iter().any(|(_, b)| stmt_list_has_yield(b))
                || els.as_ref().is_some_and(|b| stmt_list_has_yield(b))
        }
        Stmt::While { body, .. }
        | Stmt::For { body, .. }
        | Stmt::Unsafe(body)
        | Stmt::Defer(body)
        | Stmt::ErrDefer(body) => stmt_list_has_yield(body),
        Stmt::Try {
            body, catch_body, ..
        } => stmt_list_has_yield(body) || stmt_list_has_yield(catch_body),
        _ => false,
    }
}

fn stmt_list_has_await(stmts: &[Stmt]) -> bool {
    stmts.iter().any(stmt_has_await)
}

fn stmt_has_await(s: &Stmt) -> bool {
    match s {
        Stmt::Let { value, .. }
        | Stmt::ExprStmt(value)
        | Stmt::Return(Some(value))
        | Stmt::Raise(value)
        | Stmt::Yield(Some(value)) => expr_has_await(value),
        Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
            expr_has_await(target) || expr_has_await(value)
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            expr_has_await(cond)
                || stmt_list_has_await(then)
                || elifs
                    .iter()
                    .any(|(c, b)| expr_has_await(c) || stmt_list_has_await(b))
                || els.as_ref().is_some_and(|b| stmt_list_has_await(b))
        }
        Stmt::While { cond, body } => expr_has_await(cond) || stmt_list_has_await(body),
        Stmt::For { iter, body, .. } => expr_has_await(iter) || stmt_list_has_await(body),
        Stmt::Try {
            body, catch_body, ..
        } => stmt_list_has_await(body) || stmt_list_has_await(catch_body),
        Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => stmt_list_has_await(b),
        Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {
            false
        }
    }
}

fn expr_has_await(e: &Expr) -> bool {
    match e {
        Expr::Await(_) => true,
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. }
        | Expr::TypeApp { callee: expr, .. }
        | Expr::Field { obj: expr, .. } => expr_has_await(expr),
        Expr::InlineAsm { inputs, .. } => inputs.iter().any(expr_has_await),
        Expr::Binary { lhs, rhs, .. }
        | Expr::Range { lo: lhs, hi: rhs }
        | Expr::Index {
            obj: lhs,
            index: rhs,
        } => expr_has_await(lhs) || expr_has_await(rhs),
        Expr::Call { callee, args } => {
            expr_has_await(callee) || args.iter().any(expr_has_await)
        }
        Expr::NamedCall { callee, args } => {
            expr_has_await(callee) || args.iter().any(|(_, a)| expr_has_await(a))
        }
        Expr::Method { obj, args, .. } => {
            expr_has_await(obj) || args.iter().any(expr_has_await)
        }
        Expr::List(xs) => xs.iter().any(expr_has_await),
        Expr::Map(kvs) => kvs
            .iter()
            .any(|(k, v)| expr_has_await(k) || expr_has_await(v)),
        Expr::IfElse { cond, then, els } => {
            expr_has_await(cond) || expr_has_await(then) || expr_has_await(els)
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            expr_has_await(elem)
                || expr_has_await(iter)
                || cond.as_ref().is_some_and(|c| expr_has_await(c))
        }
        Expr::Slice { obj, lo, hi } => {
            expr_has_await(obj)
                || lo.as_ref().is_some_and(|x| expr_has_await(x))
                || hi.as_ref().is_some_and(|x| expr_has_await(x))
        }
        Expr::FStr(parts) => parts.iter().any(|p| match p {
            FStrPart::Expr(pe) => expr_has_await(pe),
            FStrPart::Lit(_) => false,
        }),
        _ => false,
    }
}

fn lower_program_inner(prog: &mut Program) -> Result<(), String> {
    let mut low = Lowerer::new();
    for item in prog.iter() {
        match item {
            Item::Fn(f) if f.is_async => low.uses_async = true,
            Item::Fn(f) if stmt_list_has_yield(&f.body) => low.has_generators = true,
            Item::Struct(s) => {
                for m in &s.methods {
                    if m.is_async {
                        low.uses_async = true;
                    }
                    if stmt_list_has_yield(&m.body) {
                        low.has_generators = true;
                    }
                }
            }
            _ => {}
        }
    }

    // Also rewrite `async.<name>(...)` and sync `await expr` anywhere in the program.
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => {
                let is_async = f.is_async;
                low.rewrite_async_calls_block(&mut f.body, is_async)?;
            }
            Item::Struct(s) => {
                for m in s.methods.iter_mut() {
                    let is_async = m.is_async;
                    low.rewrite_async_calls_block(&mut m.body, is_async)?;
                }
            }
            Item::Stmt(s) => low.rewrite_async_calls_stmt(s, false)?,
            _ => {}
        }
    }

    let mut async_main_wrapper: Option<FnDef> = None;

    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => {
                if f.is_async {
                    if stmt_list_has_yield(&f.body) {
                        return Err(format!(
                            "async fn '{}' cannot contain 'yield' (async generators are not supported)",
                            f.name
                        ));
                    }
                    if f.name == "main" {
                        let orig_params = f.params.clone();
                        let inner_name = "__lm_async_main_fut".to_string();
                        f.name = inner_name.clone();
                        low.lower_async_fn(f, None)?;
                        let call_args: Vec<Expr> = orig_params
                            .iter()
                            .map(|p| Expr::Ident(p.name.clone()))
                            .collect();
                        async_main_wrapper = Some(FnDef {
                            name: "main".into(),
                            type_params: Vec::new(),
                            params: orig_params,
                            ret: f.ret.clone(),
                            body: vec![Stmt::Return(Some(Expr::Call {
                                callee: Box::new(Expr::Ident("__lm_async_block_on".into())),
                                args: vec![Expr::Call {
                                    callee: Box::new(Expr::Ident(inner_name)),
                                    args: call_args,
                                }],
                            }))],
                            exported: f.exported,
                            is_pub: f.is_pub,
                            is_method: false,
                            is_unsafe: false,
                            fallible: f.fallible,
                            attrs: Vec::new(),
                            abi: None,
                            is_async: false,
                        });
                    } else {
                        low.lower_async_fn(f, None)?;
                    }
                } else if stmt_list_has_yield(&f.body) {
                    low.lower_generator_fn(f, None)?;
                }
            }
            Item::Struct(s) => {
                let sname = s.name.clone();
                for m in s.methods.iter_mut() {
                    if m.is_async {
                        if stmt_list_has_yield(&m.body) {
                            return Err(format!(
                                "async method '{sname}.{}' cannot contain 'yield'",
                                m.name
                            ));
                        }
                        low.lower_async_fn(m, Some(&sname))?;
                    } else if stmt_list_has_yield(&m.body) {
                        low.lower_generator_fn(m, Some(&sname))?;
                    }
                }
            }
            _ => {}
        }
    }

    if let Some(w) = async_main_wrapper {
        low.extra_items.push(Item::Fn(w));
    }

    if low.uses_async {
        inject_async_runtime(&mut low.extra_items);
    }

    prog.extend(low.extra_items);
    Ok(())
}

impl Lowerer {
    fn rewrite_async_calls_block(&mut self, body: &mut [Stmt], in_async: bool) -> Result<(), String> {
        for s in body.iter_mut() {
            self.rewrite_async_calls_stmt(s, in_async)?;
        }
        Ok(())
    }

    fn rewrite_async_calls_stmt(&mut self, s: &mut Stmt, in_async: bool) -> Result<(), String> {
        match s {
            Stmt::Let { value, .. }
            | Stmt::ExprStmt(value)
            | Stmt::Return(Some(value))
            | Stmt::Raise(value)
            | Stmt::Yield(Some(value)) => self.rewrite_async_calls_expr(value, in_async),
            Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
                self.rewrite_async_calls_expr(target, in_async)?;
                self.rewrite_async_calls_expr(value, in_async)
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.rewrite_async_calls_expr(cond, in_async)?;
                self.rewrite_async_calls_block(then, in_async)?;
                for (c, b) in elifs.iter_mut() {
                    self.rewrite_async_calls_expr(c, in_async)?;
                    self.rewrite_async_calls_block(b, in_async)?;
                }
                if let Some(b) = els {
                    self.rewrite_async_calls_block(b, in_async)?;
                }
                Ok(())
            }
            Stmt::While { cond, body } => {
                self.rewrite_async_calls_expr(cond, in_async)?;
                self.rewrite_async_calls_block(body, in_async)
            }
            Stmt::For { iter, body, .. } => {
                self.rewrite_async_calls_expr(iter, in_async)?;
                self.rewrite_async_calls_block(body, in_async)
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                self.rewrite_async_calls_block(body, in_async)?;
                self.rewrite_async_calls_block(catch_body, in_async)
            }
            Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                self.rewrite_async_calls_block(b, in_async)
            }
            Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {
                Ok(())
            }
        }
    }

    fn rewrite_async_calls_expr(&mut self, e: &mut Expr, in_async: bool) -> Result<(), String> {
        match e {
            Expr::Await(inner) => {
                self.rewrite_async_calls_expr(inner, in_async)?;
                self.uses_async = true;
                if !in_async {
                    let arg = std::mem::replace(&mut **inner, Expr::Nil);
                    *e = Expr::Call {
                        callee: Box::new(Expr::Ident("__lm_async_block_on".into())),
                        args: vec![arg],
                    };
                }
                return Ok(());
            }
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Cast { expr, .. }
            | Expr::TypeApp { callee: expr, .. }
            | Expr::Field { obj: expr, .. } => self.rewrite_async_calls_expr(expr, in_async)?,
            Expr::InlineAsm { inputs, .. } => {
                for a in inputs.iter_mut() {
                    self.rewrite_async_calls_expr(a, in_async)?;
                }
            }
            Expr::Binary { lhs, rhs, .. }
            | Expr::Range { lo: lhs, hi: rhs }
            | Expr::Index {
                obj: lhs,
                index: rhs,
            } => {
                self.rewrite_async_calls_expr(lhs, in_async)?;
                self.rewrite_async_calls_expr(rhs, in_async)?;
            }
            Expr::Call { callee, args } => {
                self.rewrite_async_calls_expr(callee, in_async)?;
                for a in args.iter_mut() {
                    self.rewrite_async_calls_expr(a, in_async)?;
                }
            }
            Expr::NamedCall { callee, args } => {
                self.rewrite_async_calls_expr(callee, in_async)?;
                for (_, a) in args.iter_mut() {
                    self.rewrite_async_calls_expr(a, in_async)?;
                }
            }
            Expr::Method { obj, name, args } => {
                self.rewrite_async_calls_expr(obj, in_async)?;
                for a in args.iter_mut() {
                    self.rewrite_async_calls_expr(a, in_async)?;
                }
                if matches!(&**obj, Expr::Ident(m) if m == "async") {
                    self.uses_async = true;
                    let helper = match name.as_str() {
                        "block_on" | "sleep_ms" | "yield_now" | "spawn" | "gather" | "select"
                        | "tcp_listen" | "tcp_accept" | "tcp_connect" | "tcp_read"
                        | "tcp_write" => format!("__lm_async_{name}"),
                        other => return Err(format!("async: unknown function '{other}'")),
                    };
                    let moved_args = std::mem::take(args);
                    *e = Expr::Call {
                        callee: Box::new(Expr::Ident(helper)),
                        args: moved_args,
                    };
                }
            }
            Expr::List(xs) => {
                for x in xs.iter_mut() {
                    self.rewrite_async_calls_expr(x, in_async)?;
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs.iter_mut() {
                    self.rewrite_async_calls_expr(k, in_async)?;
                    self.rewrite_async_calls_expr(v, in_async)?;
                }
            }
            Expr::IfElse { cond, then, els } => {
                self.rewrite_async_calls_expr(cond, in_async)?;
                self.rewrite_async_calls_expr(then, in_async)?;
                self.rewrite_async_calls_expr(els, in_async)?;
            }
            Expr::ListComp {
                elem, iter, cond, ..
            } => {
                self.rewrite_async_calls_expr(elem, in_async)?;
                self.rewrite_async_calls_expr(iter, in_async)?;
                if let Some(c) = cond {
                    self.rewrite_async_calls_expr(c, in_async)?;
                }
            }
            Expr::Slice { obj, lo, hi } => {
                self.rewrite_async_calls_expr(obj, in_async)?;
                if let Some(l) = lo {
                    self.rewrite_async_calls_expr(l, in_async)?;
                }
                if let Some(h) = hi {
                    self.rewrite_async_calls_expr(h, in_async)?;
                }
            }
            Expr::FStr(parts) => {
                for p in parts.iter_mut() {
                    if let FStrPart::Expr(pe) = p {
                        self.rewrite_async_calls_expr(pe, in_async)?;
                    }
                }
            }
            Expr::Lambda { body, .. } => {
                for st in body.iter_mut() {
                    self.rewrite_async_calls_stmt(st, false)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    // ─── Generator lowering ─────────────────────────────────────────────────

    fn lower_generator_fn(&mut self, f: &mut FnDef, owner: Option<&str>) -> Result<(), String> {
        let sym = match owner {
            Some(s) => format!("__lm_Gen_{}__{}", sanitize_sym(s), sanitize_sym(&f.name)),
            None => format!("__lm_Gen_{}", sanitize_sym(&f.name)),
        };
        let struct_name = self.fresh(&format!("{sym}_"));

        let mut body = std::mem::take(&mut f.body);
        self.lower_for_loops_block(&mut body, true);

        let mut cfg = CfgBuilder::new();
        cfg.lower_block(&body, false)?;
        cfg.finish_tail();

        self.emit_generator_struct_and_stub(f, &struct_name, &cfg);
        Ok(())
    }

    // ─── Async function lowering ────────────────────────────────────────────

    fn lower_async_fn(&mut self, f: &mut FnDef, owner: Option<&str>) -> Result<(), String> {
        let sym = match owner {
            Some(s) => format!("__lm_Fut_{}__{}", sanitize_sym(s), sanitize_sym(&f.name)),
            None => format!("__lm_Fut_{}", sanitize_sym(&f.name)),
        };
        let struct_name = self.fresh(&format!("{sym}_"));

        let mut body = std::mem::take(&mut f.body);
        self.anf_hoist_block(&mut body);
        self.lower_for_loops_block(&mut body, true);

        let mut cfg = CfgBuilder::new();
        cfg.lower_block(&body, true)?;
        cfg.finish_tail();

        self.emit_async_struct_and_stub(f, &struct_name, &cfg);
        Ok(())
    }

    // Hoists nested `Expr::Await` into flat `let #awN = await fut` statements so
    // `Expr::Await` only appears at top-level statement RHS/expr positions.
    fn anf_hoist_block(&mut self, body: &mut Vec<Stmt>) {
        let old = std::mem::take(body);
        for mut st in old {
            self.anf_hoist_stmt(&mut st, body);
        }
    }

    fn anf_hoist_stmt(&mut self, s: &mut Stmt, out: &mut Vec<Stmt>) {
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
                self.anf_hoist_expr(target, out);
                if matches!(value, Expr::Await(_)) && !matches!(target, Expr::Ident(_)) {
                    let tmp = self.fresh("__lm_aw");
                    let val = std::mem::replace(value, Expr::Ident(tmp.clone()));
                    out.push(Stmt::Let {
                        name: tmp,
                        mutable: false,
                        ty: Type::Unknown,
                        value: val,
                    });
                }
                out.push(Stmt::Assign {
                    target: target.clone(),
                    value: value.clone(),
                });
            }
            Stmt::DerefAssign { ptr, value } => {
                self.anf_hoist_expr(ptr, out);
                self.anf_hoist_expr(value, out);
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

    fn anf_hoist_expr(&mut self, e: &mut Expr, out: &mut Vec<Stmt>) {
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
            } => {
                self.anf_hoist_expr(lhs, out);
                self.anf_hoist_expr(rhs, out);
            }
            Expr::Call { callee, args } => {
                self.anf_hoist_expr(callee, out);
                for a in args.iter_mut() {
                    self.anf_hoist_expr(a, out);
                }
            }
            Expr::NamedCall { callee, args } => {
                self.anf_hoist_expr(callee, out);
                for (_, a) in args.iter_mut() {
                    self.anf_hoist_expr(a, out);
                }
            }
            Expr::Method { obj, args, .. } => {
                self.anf_hoist_expr(obj, out);
                for a in args.iter_mut() {
                    self.anf_hoist_expr(a, out);
                }
            }
            Expr::List(xs) => {
                for x in xs.iter_mut() {
                    self.anf_hoist_expr(x, out);
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs.iter_mut() {
                    self.anf_hoist_expr(k, out);
                    self.anf_hoist_expr(v, out);
                }
            }
            Expr::IfElse { cond, then, els } => {
                self.anf_hoist_expr(cond, out);
                self.anf_hoist_expr(then, out);
                self.anf_hoist_expr(els, out);
            }
            Expr::Slice { obj, lo, hi } => {
                self.anf_hoist_expr(obj, out);
                if let Some(l) = lo {
                    self.anf_hoist_expr(l, out);
                }
                if let Some(h) = hi {
                    self.anf_hoist_expr(h, out);
                }
            }
            Expr::FStr(parts) => {
                for p in parts.iter_mut() {
                    if let FStrPart::Expr(pe) = p {
                        self.anf_hoist_expr(pe, out);
                    }
                }
            }
            _ => {}
        }
    }

    // Rewrites `Stmt::For` into `Stmt::While` whenever suspending inside the
    // loop body is possible (`yield` / `await`). Non-suspending `for` loops
    // inside async/generators remain native `Stmt::For`.
    fn lower_for_loops_block(&mut self, body: &mut Vec<Stmt>, may_suspend: bool) {
        if !may_suspend {
            return;
        }
        let old = std::mem::take(body);
        for mut s in old {
            match &mut s {
                Stmt::If {
                    then, elifs, els, ..
                } => {
                    self.lower_for_loops_block(then, true);
                    for (_, b) in elifs.iter_mut() {
                        self.lower_for_loops_block(b, true);
                    }
                    if let Some(b) = els {
                        self.lower_for_loops_block(b, true);
                    }
                    body.push(s);
                }
                Stmt::While { body: wb, .. } => {
                    self.lower_for_loops_block(wb, true);
                    body.push(s);
                }
                Stmt::Try {
                    body: tb,
                    catch_body,
                    ..
                } => {
                    self.lower_for_loops_block(tb, true);
                    self.lower_for_loops_block(catch_body, true);
                    body.push(s);
                }
                Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                    self.lower_for_loops_block(b, true);
                    body.push(s);
                }
                Stmt::For { var, iter, body: fb } => {
                    self.lower_for_loops_block(fb, true);
                    if stmt_list_has_yield(fb) || stmt_list_has_await(fb) {
                        self.lower_single_for(var, iter, fb, body);
                    } else {
                        body.push(Stmt::For {
                            var: var.clone(),
                            iter: iter.clone(),
                            body: fb.clone(),
                        });
                    }
                }
                _ => body.push(s),
            }
        }
    }

    fn lower_single_for(
        &mut self,
        var: &str,
        iter: &Expr,
        fb: &mut Vec<Stmt>,
        out: &mut Vec<Stmt>,
    ) {
        let range_bounds = match iter {
            Expr::Range { lo, hi } => Some((Some((**lo).clone()), (**hi).clone())),
            Expr::Call { callee, args } if matches!(&**callee, Expr::Ident(n) if n == "range") => {
                match args.as_slice() {
                    [hi] => Some((None, hi.clone())),
                    [lo, hi] => Some((Some(lo.clone()), hi.clone())),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some((lo_opt, hi)) = range_bounds {
            let cur = self.fresh("__lm_fi");
            let lim = self.fresh("__lm_fl");
            out.push(Stmt::Let {
                name: cur.clone(),
                mutable: true,
                ty: Type::Unknown,
                value: lo_opt.unwrap_or(Expr::Int(0)),
            });
            out.push(Stmt::Let {
                name: lim.clone(),
                mutable: false,
                ty: Type::Unknown,
                value: hi,
            });
            let mut wb = Vec::with_capacity(fb.len() + 2);
            wb.push(Stmt::Let {
                name: var.to_string(),
                mutable: false,
                ty: Type::Unknown,
                value: Expr::Ident(cur.clone()),
            });
            wb.push(Stmt::Assign {
                target: Expr::Ident(cur.clone()),
                value: Expr::Binary {
                    op: BinOp::Add,
                    lhs: Box::new(Expr::Ident(cur.clone())),
                    rhs: Box::new(Expr::Int(1)),
                },
            });
            wb.append(fb);
            out.push(Stmt::While {
                cond: Expr::Binary {
                    op: BinOp::Lt,
                    lhs: Box::new(Expr::Ident(cur)),
                    rhs: Box::new(Expr::Ident(lim)),
                },
                body: wb,
            });
            return;
        }

        // General iterable lowering (list / map / str / generator struct).
        let it_var = self.fresh("__lm_fit");
        let idx_var = self.fresh("__lm_fidx");
        out.push(Stmt::Let {
            name: it_var.clone(),
            mutable: true,
            ty: Type::Unknown,
            value: iter.clone(),
        });
        out.push(Stmt::Let {
            name: idx_var.clone(),
            mutable: true,
            ty: Type::Unknown,
            value: Expr::Int(0),
        });
        let map_check = Expr::Binary {
            op: BinOp::Eq,
            lhs: Box::new(Expr::Call {
                callee: Box::new(Expr::Ident("type".into())),
                args: vec![Expr::Ident(it_var.clone())],
            }),
            rhs: Box::new(Expr::Str(std::rc::Rc::new("map".into()))),
        };
        let mut if_map = vec![Stmt::Assign {
            target: Expr::Ident(it_var.clone()),
            value: Expr::Method {
                obj: Box::new(Expr::Ident(it_var.clone())),
                name: "keys".into(),
                args: Vec::new(),
            },
        }];
        let _ = &mut if_map;
        let elifs = if self.has_generators {
            vec![(
                Expr::Binary {
                    op: BinOp::Eq,
                    lhs: Box::new(Expr::Call {
                        callee: Box::new(Expr::Ident("type".into())),
                        args: vec![Expr::Ident(it_var.clone())],
                    }),
                    rhs: Box::new(Expr::Str(std::rc::Rc::new("struct".into()))),
                },
                vec![Stmt::Assign {
                    target: Expr::Ident(it_var.clone()),
                    value: Expr::Method {
                        obj: Box::new(Expr::Ident(it_var.clone())),
                        name: "collect".into(),
                        args: Vec::new(),
                    },
                }],
            )]
        } else {
            Vec::new()
        };
        out.push(Stmt::If {
            cond: map_check,
            then: if_map,
            elifs,
            els: None,
        });

        let mut wb = Vec::with_capacity(fb.len() + 2);
        wb.push(Stmt::Let {
            name: var.to_string(),
            mutable: false,
            ty: Type::Unknown,
            value: Expr::Index {
                obj: Box::new(Expr::Ident(it_var.clone())),
                index: Box::new(Expr::Ident(idx_var.clone())),
            },
        });
        wb.push(Stmt::Assign {
            target: Expr::Ident(idx_var.clone()),
            value: Expr::Binary {
                op: BinOp::Add,
                lhs: Box::new(Expr::Ident(idx_var.clone())),
                rhs: Box::new(Expr::Int(1)),
            },
        });
        wb.append(fb);
        out.push(Stmt::While {
            cond: Expr::Binary {
                op: BinOp::Lt,
                lhs: Box::new(Expr::Ident(idx_var)),
                rhs: Box::new(Expr::Call {
                    callee: Box::new(Expr::Ident("len".into())),
                    args: vec![Expr::Ident(it_var)],
                }),
            },
            body: wb,
        });
    }

    fn emit_generator_struct_and_stub(
        &mut self,
        f: &mut FnDef,
        struct_name: &str,
        cfg: &CfgBuilder,
    ) {
        let (frame_vars, mut blocks) = prepare_frame(f, cfg);

        let mut fields = vec![
            Field {
                name: "__state".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
            },
            Field {
                name: "__val".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
            },
        ];
        for v in &frame_vars {
            fields.push(Field {
                name: v.clone(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
            });
        }

        // Generate `#step(self) -> bool`
        let mut arms: Vec<(usize, Vec<Stmt>)> = Vec::new();
        for (id, blk) in blocks.drain(..).enumerate() {
            let mut arm_body = blk.stmts;
            match blk.term {
                Term::Goto(t) => {
                    arm_body.push(set_self_field("__state", Expr::Int(t as i64)));
                }
                Term::Branch {
                    cond,
                    then_bb,
                    else_bb,
                } => {
                    arm_body.push(Stmt::If {
                        cond,
                        then: vec![set_self_field("__state", Expr::Int(then_bb as i64))],
                        elifs: Vec::new(),
                        els: Some(vec![set_self_field("__state", Expr::Int(else_bb as i64))]),
                    });
                }
                Term::Yield { val, next_bb } => {
                    arm_body.push(set_self_field("__val", val));
                    arm_body.push(set_self_field("__state", Expr::Int(next_bb as i64)));
                    arm_body.push(Stmt::Return(Some(Expr::Bool(true))));
                }
                Term::Return(_) | Term::Done => {
                    arm_body.push(set_self_field("__state", Expr::Int(-1)));
                    arm_body.push(Stmt::Return(Some(Expr::Bool(false))));
                }
                Term::Await { .. } => unreachable!(),
            }
            if let Some((cvar, cbb)) = blk.catch {
                let err_tmp = "__lm_gen_err".to_string();
                arm_body = vec![Stmt::Try {
                    body: arm_body,
                    catch_var: err_tmp.clone(),
                    catch_body: vec![
                        set_self_field(&cvar, Expr::Ident(err_tmp)),
                        set_self_field("__state", Expr::Int(cbb as i64)),
                    ],
                }];
            }
            arms.push((id, arm_body));
        }

        let step_body = vec![Stmt::While {
            cond: Expr::Bool(true),
            body: vec![build_state_dispatch(
                arms,
                vec![Stmt::Return(Some(Expr::Bool(false)))],
            )],
        }];

        let step_fn = make_method("__lm_step", Vec::new(), step_body);
        let next_fn = make_method(
            "next",
            Vec::new(),
            vec![
                Stmt::If {
                    cond: Expr::Method {
                        obj: Box::new(Expr::SelfExpr),
                        name: "__lm_step".into(),
                        args: Vec::new(),
                    },
                    then: vec![Stmt::Return(Some(self_field("__val")))],
                    elifs: Vec::new(),
                    els: None,
                },
                Stmt::Return(Some(Expr::Nil)),
            ],
        );
        let done_fn = make_method(
            "done",
            Vec::new(),
            vec![Stmt::Return(Some(Expr::Binary {
                op: BinOp::Lt,
                lhs: Box::new(self_field("__state")),
                rhs: Box::new(Expr::Int(0)),
            }))],
        );
        let iter_fn = make_method("__iter__", Vec::new(), vec![Stmt::Return(Some(Expr::SelfExpr))]);
        let collect_fn = make_method(
            "collect",
            Vec::new(),
            vec![
                Stmt::Let {
                    name: "__lm_gc".into(),
                    mutable: true,
                    ty: Type::Unknown,
                    value: Expr::List(Vec::new()),
                },
                Stmt::While {
                    cond: Expr::Method {
                        obj: Box::new(Expr::SelfExpr),
                        name: "__lm_step".into(),
                        args: Vec::new(),
                    },
                    body: vec![Stmt::ExprStmt(Expr::Method {
                        obj: Box::new(Expr::Ident("__lm_gc".into())),
                        name: "push".into(),
                        args: vec![self_field("__val")],
                    })],
                },
                Stmt::Return(Some(Expr::Ident("__lm_gc".into()))),
            ],
        );

        self.extra_items.push(Item::Struct(StructDef {
            name: struct_name.into(),
            type_params: Vec::new(),
            trait_name: None,
            target_type_args: Vec::new(),
            fields,
            methods: vec![step_fn, next_fn, done_fn, iter_fn, collect_fn],
            is_pub: false,
            repr_c: false,
            is_union: false,
            packed: false,
            align: None,
            attrs: Vec::new(),
        }));

        // Stub generator function returning `#Gen_<name>(0, nil, params..., nils...)`
        let mut ctor_args = vec![Expr::Int(0), Expr::Nil];
        ctor_args.extend(init_frame_args(f, &frame_vars));
        f.body = vec![Stmt::Return(Some(Expr::Call {
            callee: Box::new(Expr::Ident(struct_name.into())),
            args: ctor_args,
        }))];
        f.ret = Type::Unknown;
    }

    fn emit_async_struct_and_stub(
        &mut self,
        f: &mut FnDef,
        struct_name: &str,
        cfg: &CfgBuilder,
    ) {
        let (frame_vars, mut blocks) = prepare_frame(f, cfg);

        let mut fields = vec![
            Field {
                name: "__state".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
            },
            Field {
                name: "__done".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
            },
            Field {
                name: "__result".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
            },
            Field {
                name: "__error".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
            },
            Field {
                name: "__sub".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
            },
        ];
        for v in &frame_vars {
            fields.push(Field {
                name: v.clone(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
            });
        }

        // First allocate resume states for each `Term::Await`.
        let mut next_state = blocks.len();
        let mut arms: Vec<(usize, Vec<Stmt>)> = Vec::new();
        for (id, blk) in blocks.drain(..).enumerate() {
            let catch_info = blk.catch.clone();
            let mut arm_body = blk.stmts;
            match blk.term {
                Term::Goto(t) => {
                    arm_body.push(set_self_field("__state", Expr::Int(t as i64)));
                }
                Term::Branch {
                    cond,
                    then_bb,
                    else_bb,
                } => {
                    arm_body.push(Stmt::If {
                        cond,
                        then: vec![set_self_field("__state", Expr::Int(then_bb as i64))],
                        elifs: Vec::new(),
                        els: Some(vec![set_self_field("__state", Expr::Int(else_bb as i64))]),
                    });
                }
                Term::Await {
                    fut,
                    dst,
                    next_bb,
                    catch_bb,
                } => {
                    let resume_state = next_state;
                    next_state += 1;
                    arm_body.push(set_self_field("__sub", fut));
                    arm_body.push(set_self_field("__state", Expr::Int(resume_state as i64)));

                    // Build resume state: wait for `self.__sub.poll()`, extract result/error.
                    let mut rbody = Vec::new();
                    rbody.push(Stmt::If {
                        cond: Expr::Unary {
                            op: UnOp::Not,
                            expr: Box::new(Expr::Method {
                                obj: Box::new(self_field("__sub")),
                                name: "poll".into(),
                                args: Vec::new(),
                            }),
                        },
                        then: vec![Stmt::Return(Some(Expr::Bool(false)))],
                        elifs: Vec::new(),
                        els: None,
                    });
                    let err_expr = Expr::Field {
                        obj: Box::new(self_field("__sub")),
                        name: "__error".into(),
                    };
                    let err_then = match (catch_info.as_ref(), catch_bb) {
                        (Some((cvar, _)), Some(cbb)) => vec![
                            set_self_field(cvar, err_expr),
                            set_self_field("__sub", Expr::Nil),
                            set_self_field("__state", Expr::Int(cbb as i64)),
                        ],
                        _ => vec![
                            set_self_field("__error", err_expr),
                            set_self_field("__sub", Expr::Nil),
                            set_self_field("__done", Expr::Bool(true)),
                            set_self_field("__state", Expr::Int(-1)),
                            Stmt::Return(Some(Expr::Bool(true))),
                        ],
                    };
                    let mut ok_body = Vec::new();
                    if let Some(d) = dst {
                        ok_body.push(set_self_field(
                            &d,
                            Expr::Field {
                                obj: Box::new(self_field("__sub")),
                                name: "__result".into(),
                            },
                        ));
                    }
                    ok_body.push(set_self_field("__sub", Expr::Nil));
                    ok_body.push(set_self_field("__state", Expr::Int(next_bb as i64)));
                    rbody.push(Stmt::If {
                        cond: Expr::Binary {
                            op: BinOp::Ne,
                            lhs: Box::new(Expr::Field {
                                obj: Box::new(self_field("__sub")),
                                name: "__error".into(),
                            }),
                            rhs: Box::new(Expr::Nil),
                        },
                        then: err_then,
                        elifs: Vec::new(),
                        els: Some(ok_body),
                    });
                    arms.push((resume_state, rbody));
                }
                Term::Return(val) => {
                    arm_body.push(set_self_field("__result", val));
                    arm_body.push(set_self_field("__done", Expr::Bool(true)));
                    arm_body.push(set_self_field("__state", Expr::Int(-1)));
                    arm_body.push(Stmt::Return(Some(Expr::Bool(true))));
                }
                Term::Done => {
                    arm_body.push(set_self_field("__done", Expr::Bool(true)));
                    arm_body.push(set_self_field("__state", Expr::Int(-1)));
                    arm_body.push(Stmt::Return(Some(Expr::Bool(true))));
                }
                Term::Yield { .. } => unreachable!(),
            }
            if let Some((cvar, cbb)) = catch_info {
                let err_tmp = "__lm_fut_in_err".to_string();
                arm_body = vec![Stmt::Try {
                    body: arm_body,
                    catch_var: err_tmp.clone(),
                    catch_body: vec![
                        set_self_field(&cvar, Expr::Ident(err_tmp)),
                        set_self_field("__state", Expr::Int(cbb as i64)),
                    ],
                }];
            }
            arms.push((id, arm_body));
        }

        arms.sort_by_key(|(id, _)| *id);

        let poll_loop = Stmt::While {
            cond: Expr::Bool(true),
            body: vec![build_state_dispatch(
                arms,
                vec![
                    set_self_field("__done", Expr::Bool(true)),
                    Stmt::Return(Some(Expr::Bool(true))),
                ],
            )],
        };

        let poll_body = vec![
            Stmt::If {
                cond: self_field("__done"),
                then: vec![Stmt::Return(Some(Expr::Bool(true)))],
                elifs: Vec::new(),
                els: None,
            },
            Stmt::Try {
                body: vec![poll_loop],
                catch_var: "__lm_async_uncaught".into(),
                catch_body: vec![
                    set_self_field("__error", Expr::Ident("__lm_async_uncaught".into())),
                    set_self_field("__done", Expr::Bool(true)),
                    set_self_field("__state", Expr::Int(-1)),
                    Stmt::Return(Some(Expr::Bool(true))),
                ],
            },
        ];

        let poll_fn = make_method("poll", Vec::new(), poll_body);
        self.extra_items.push(Item::Struct(StructDef {
            name: struct_name.into(),
            type_params: Vec::new(),
            trait_name: None,
            target_type_args: Vec::new(),
            fields,
            methods: vec![poll_fn],
            is_pub: false,
            repr_c: false,
            is_union: false,
            packed: false,
            align: None,
            attrs: Vec::new(),
        }));

        let mut ctor_args = vec![
            Expr::Int(0),
            Expr::Bool(false),
            Expr::Nil,
            Expr::Nil,
            Expr::Nil,
        ];
        ctor_args.extend(init_frame_args(f, &frame_vars));
        f.body = vec![Stmt::Return(Some(Expr::Call {
            callee: Box::new(Expr::Ident(struct_name.into())),
            args: ctor_args,
        }))];
        f.is_async = false;
        f.ret = Type::Unknown;
    }
}

fn build_state_dispatch(arms: Vec<(usize, Vec<Stmt>)>, fallback: Vec<Stmt>) -> Stmt {
    let mut iter = arms.into_iter();
    let Some((first_id, first_body)) = iter.next() else {
        return Stmt::Unsafe(fallback);
    };
    let cond0 = state_eq(first_id);
    let elifs = iter.map(|(id, b)| (state_eq(id), b)).collect();
    Stmt::If {
        cond: cond0,
        then: first_body,
        elifs,
        els: Some(fallback),
    }
}

fn state_eq(id: usize) -> Expr {
    Expr::Binary {
        op: BinOp::Eq,
        lhs: Box::new(self_field("__state")),
        rhs: Box::new(Expr::Int(id as i64)),
    }
}

fn self_field(name: &str) -> Expr {
    Expr::Field {
        obj: Box::new(Expr::SelfExpr),
        name: name.into(),
    }
}

fn set_self_field(name: &str, value: Expr) -> Stmt {
    Stmt::Assign {
        target: self_field(name),
        value,
    }
}

fn make_method(name: &str, extra_params: Vec<Param>, body: Vec<Stmt>) -> FnDef {
    let mut params = vec![Param {
        name: "self".into(),
        ty: Type::Unknown,
        default: None,
        is_restrict: false,
    }];
    params.extend(extra_params);
    FnDef {
        name: name.into(),
        type_params: Vec::new(),
        params,
        ret: Type::Unknown,
        body,
        exported: false,
        is_pub: false,
        is_method: true,
        is_unsafe: false,
        fallible: false,
        attrs: Vec::new(),
        abi: None,
        is_async: false,
    }
}

fn init_frame_args(f: &FnDef, frame_vars: &[String]) -> Vec<Expr> {
    let param_set: HashSet<&str> = f.params.iter().map(|p| p.name.as_str()).collect();
    frame_vars
        .iter()
        .map(|v| {
            if v == "__self" && f.is_method {
                Expr::SelfExpr
            } else if param_set.contains(v.as_str()) {
                Expr::Ident(v.clone())
            } else {
                Expr::Nil
            }
        })
        .collect()
}

// ─── Control Flow Graph Builder ─────────────────────────────────────────────

enum Term {
    Goto(usize),
    Branch {
        cond: Expr,
        then_bb: usize,
        else_bb: usize,
    },
    Yield {
        val: Expr,
        next_bb: usize,
    },
    Await {
        fut: Expr,
        dst: Option<String>,
        next_bb: usize,
        catch_bb: Option<usize>,
    },
    Return(Expr),
    Done,
}

struct Block {
    stmts: Vec<Stmt>,
    term: Term,
    catch: Option<(String, usize)>,
}

struct CfgBuilder {
    blocks: Vec<Block>,
    cur: usize,
    loops: Vec<(usize, usize)>,
    catches: Vec<(String, usize)>,
    locals: Vec<String>,
    local_set: HashSet<String>,
}

impl CfgBuilder {
    fn new() -> Self {
        let entry = Block {
            stmts: Vec::new(),
            term: Term::Done,
            catch: None,
        };
        Self {
            blocks: vec![entry],
            cur: 0,
            loops: Vec::new(),
            catches: Vec::new(),
            locals: Vec::new(),
            local_set: HashSet::new(),
        }
    }

    fn record_local(&mut self, name: &str) {
        if self.local_set.insert(name.to_string()) {
            self.locals.push(name.to_string());
        }
    }

    fn new_bb(&mut self) -> usize {
        let id = self.blocks.len();
        self.blocks.push(Block {
            stmts: Vec::new(),
            term: Term::Done,
            catch: self.catches.last().cloned(),
        });
        id
    }

    fn finish_tail(&mut self) {
        if matches!(self.blocks[self.cur].term, Term::Done) {
            self.blocks[self.cur].term = Term::Return(Expr::Nil);
        }
    }

    fn lower_block(&mut self, body: &[Stmt], is_async: bool) -> Result<(), String> {
        for s in body {
            self.lower_stmt(s, is_async)?;
        }
        Ok(())
    }

    fn lower_stmt(&mut self, s: &Stmt, is_async: bool) -> Result<(), String> {
        match s {
            Stmt::SrcLine(n) => {
                self.blocks[self.cur].stmts.push(Stmt::SrcLine(*n));
            }
            Stmt::Let {
                name,
                mutable,
                ty,
                value,
            } => {
                self.record_local(name);
                if let Expr::Await(fut) = value {
                    let next_bb = self.new_bb();
                    let catch_bb = self.catches.last().map(|&(_, b)| b);
                    self.blocks[self.cur].term = Term::Await {
                        fut: (**fut).clone(),
                        dst: Some(name.clone()),
                        next_bb,
                        catch_bb,
                    };
                    self.cur = next_bb;
                } else {
                    self.blocks[self.cur].stmts.push(Stmt::Let {
                        name: name.clone(),
                        mutable: *mutable,
                        ty: ty.clone(),
                        value: value.clone(),
                    });
                }
            }
            Stmt::Assign { target, value } => {
                if let Expr::Await(fut) = value {
                    let dst = match target {
                        Expr::Ident(n) => Some(n.clone()),
                        _ => None,
                    };
                    let next_bb = self.new_bb();
                    let catch_bb = self.catches.last().map(|&(_, b)| b);
                    self.blocks[self.cur].term = Term::Await {
                        fut: (**fut).clone(),
                        dst,
                        next_bb,
                        catch_bb,
                    };
                    self.cur = next_bb;
                } else {
                    self.blocks[self.cur].stmts.push(Stmt::Assign {
                        target: target.clone(),
                        value: value.clone(),
                    });
                }
            }
            Stmt::DerefAssign { ptr, value } => {
                self.blocks[self.cur].stmts.push(Stmt::DerefAssign {
                    ptr: ptr.clone(),
                    value: value.clone(),
                });
            }
            Stmt::ExprStmt(e) => {
                if let Expr::Await(fut) = e {
                    let next_bb = self.new_bb();
                    let catch_bb = self.catches.last().map(|&(_, b)| b);
                    self.blocks[self.cur].term = Term::Await {
                        fut: (**fut).clone(),
                        dst: None,
                        next_bb,
                        catch_bb,
                    };
                    self.cur = next_bb;
                } else {
                    self.blocks[self.cur].stmts.push(Stmt::ExprStmt(e.clone()));
                }
            }
            Stmt::Raise(e) => {
                self.blocks[self.cur].stmts.push(Stmt::Raise(e.clone()));
            }
            Stmt::Yield(opt) => {
                let next_bb = self.new_bb();
                let val = opt.clone().unwrap_or(Expr::Nil);
                self.blocks[self.cur].term = Term::Yield { val, next_bb };
                self.cur = next_bb;
            }
            Stmt::Return(opt) => {
                let val = opt.clone().unwrap_or(Expr::Nil);
                self.blocks[self.cur].term = Term::Return(val);
                let dead = self.new_bb();
                self.cur = dead;
            }
            Stmt::Break => {
                let Some(&(_, brk)) = self.loops.last() else {
                    return Err("break outside loop".into());
                };
                self.blocks[self.cur].term = Term::Goto(brk);
                let dead = self.new_bb();
                self.cur = dead;
            }
            Stmt::Continue => {
                let Some(&(cont, _)) = self.loops.last() else {
                    return Err("continue outside loop".into());
                };
                self.blocks[self.cur].term = Term::Goto(cont);
                let dead = self.new_bb();
                self.cur = dead;
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                let join_bb = self.new_bb();
                let mut branches: Vec<(&Expr, &Vec<Stmt>)> = vec![(cond, then)];
                for (c, b) in elifs {
                    branches.push((c, b));
                }
                let n = branches.len();
                for (i, (c, b)) in branches.into_iter().enumerate() {
                    let then_bb = self.new_bb();
                    let else_bb = if i + 1 == n && els.is_none() {
                        join_bb
                    } else {
                        self.new_bb()
                    };
                    self.blocks[self.cur].term = Term::Branch {
                        cond: c.clone(),
                        then_bb,
                        else_bb,
                    };
                    self.cur = then_bb;
                    self.lower_block(b, is_async)?;
                    if matches!(self.blocks[self.cur].term, Term::Done) {
                        self.blocks[self.cur].term = Term::Goto(join_bb);
                    }
                    self.cur = else_bb;
                }
                if let Some(eb) = els {
                    self.lower_block(eb, is_async)?;
                    if matches!(self.blocks[self.cur].term, Term::Done) {
                        self.blocks[self.cur].term = Term::Goto(join_bb);
                    }
                }
                self.cur = join_bb;
            }
            Stmt::While { cond, body } => {
                let head_bb = self.new_bb();
                let body_bb = self.new_bb();
                let exit_bb = self.new_bb();
                self.blocks[self.cur].term = Term::Goto(head_bb);
                self.blocks[head_bb].term = Term::Branch {
                    cond: cond.clone(),
                    then_bb: body_bb,
                    else_bb: exit_bb,
                };
                self.loops.push((head_bb, exit_bb));
                self.cur = body_bb;
                self.lower_block(body, is_async)?;
                if matches!(self.blocks[self.cur].term, Term::Done) {
                    self.blocks[self.cur].term = Term::Goto(head_bb);
                }
                self.loops.pop();
                self.cur = exit_bb;
            }
            Stmt::For { .. } => {
                // Non-suspending `for` loop inside an async/generator fn stays intact.
                // Any `let`/`for var` is only local to the single sync statement;
                // no need to hoist into frame, just clone statement.
                self.blocks[self.cur].stmts.push(s.clone());
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                self.record_local(catch_var);
                let catch_bb = self.new_bb();
                let join_bb = self.new_bb();
                let outer_catch = self.catches.last().cloned();
                self.blocks[catch_bb].catch = outer_catch;

                self.catches.push((catch_var.clone(), catch_bb));
                let try_bb = self.new_bb();
                self.blocks[self.cur].term = Term::Goto(try_bb);
                self.cur = try_bb;
                self.lower_block(body, is_async)?;
                if matches!(self.blocks[self.cur].term, Term::Done) {
                    self.blocks[self.cur].term = Term::Goto(join_bb);
                }
                self.catches.pop();

                self.cur = catch_bb;
                self.lower_block(catch_body, is_async)?;
                if matches!(self.blocks[self.cur].term, Term::Done) {
                    self.blocks[self.cur].term = Term::Goto(join_bb);
                }
                self.cur = join_bb;
            }
            Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                self.lower_block(b, is_async)?;
            }
        }
        Ok(())
    }
}

fn prepare_frame(f: &FnDef, cfg: &CfgBuilder) -> (Vec<String>, Vec<Block>) {
    let mut frame_vars: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for p in &f.params {
        let field = if p.name == "self" && f.is_method {
            "__self".to_string()
        } else {
            p.name.clone()
        };
        if seen.insert(field.clone()) {
            frame_vars.push(field);
        }
    }
    for l in &cfg.locals {
        if seen.insert(l.clone()) {
            frame_vars.push(l.clone());
        }
    }

    let mut field_set: HashSet<String> = seen;
    let map_self = f.is_method;
    let blocks = cfg
        .blocks
        .iter()
        .map(|b| Block {
            stmts: b
                .stmts
                .iter()
                .map(|s| rewrite_stmt_to_frame(s, &mut field_set, map_self))
                .collect(),
            term: rewrite_term_to_frame(&b.term, &field_set, map_self),
            catch: b.catch.clone(),
        })
        .collect();
    (frame_vars, blocks)
}

fn rewrite_term_to_frame(t: &Term, fields: &HashSet<String>, map_self: bool) -> Term {
    match t {
        Term::Goto(n) => Term::Goto(*n),
        Term::Branch {
            cond,
            then_bb,
            else_bb,
        } => Term::Branch {
            cond: rewrite_expr_to_frame(cond, fields, map_self),
            then_bb: *then_bb,
            else_bb: *else_bb,
        },
        Term::Yield { val, next_bb } => Term::Yield {
            val: rewrite_expr_to_frame(val, fields, map_self),
            next_bb: *next_bb,
        },
        Term::Await {
            fut,
            dst,
            next_bb,
            catch_bb,
        } => Term::Await {
            fut: rewrite_expr_to_frame(fut, fields, map_self),
            dst: dst.clone(),
            next_bb: *next_bb,
            catch_bb: *catch_bb,
        },
        Term::Return(e) => Term::Return(rewrite_expr_to_frame(e, fields, map_self)),
        Term::Done => Term::Done,
    }
}

fn rewrite_stmt_to_frame(s: &Stmt, fields: &mut HashSet<String>, map_self: bool) -> Stmt {
    match s {
        Stmt::Let { name, value, .. } if fields.contains(name) => Stmt::Assign {
            target: self_field(name),
            value: rewrite_expr_to_frame(value, fields, map_self),
        },
        Stmt::Let {
            name,
            mutable,
            ty,
            value,
        } => {
            let v = rewrite_expr_to_frame(value, fields, map_self);
            Stmt::Let {
                name: name.clone(),
                mutable: *mutable,
                ty: ty.clone(),
                value: v,
            }
        }
        Stmt::Assign { target, value } => Stmt::Assign {
            target: rewrite_expr_to_frame(target, fields, map_self),
            value: rewrite_expr_to_frame(value, fields, map_self),
        },
        Stmt::DerefAssign { ptr, value } => Stmt::DerefAssign {
            ptr: rewrite_expr_to_frame(ptr, fields, map_self),
            value: rewrite_expr_to_frame(value, fields, map_self),
        },
        Stmt::ExprStmt(e) => Stmt::ExprStmt(rewrite_expr_to_frame(e, fields, map_self)),
        Stmt::Return(opt) => Stmt::Return(
            opt.as_ref()
                .map(|e| rewrite_expr_to_frame(e, fields, map_self)),
        ),
        Stmt::Raise(e) => Stmt::Raise(rewrite_expr_to_frame(e, fields, map_self)),
        Stmt::For { var, iter, body } => {
            let r_iter = rewrite_expr_to_frame(iter, fields, map_self);
            // Loop var & inner locals inside a synchronous `for` stay scoped locally, not on frame.
            let mut inner_fields = fields.clone();
            inner_fields.remove(var);
            let r_body = body
                .iter()
                .map(|st| {
                    if let Stmt::Let { name, .. } = st {
                        inner_fields.remove(name);
                    }
                    rewrite_stmt_to_frame(st, &mut inner_fields, map_self)
                })
                .collect();
            Stmt::For {
                var: var.clone(),
                iter: r_iter,
                body: r_body,
            }
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => Stmt::If {
            cond: rewrite_expr_to_frame(cond, fields, map_self),
            then: then
                .iter()
                .map(|st| rewrite_stmt_to_frame(st, fields, map_self))
                .collect(),
            elifs: elifs
                .iter()
                .map(|(c, b)| {
                    (
                        rewrite_expr_to_frame(c, fields, map_self),
                        b.iter()
                            .map(|st| rewrite_stmt_to_frame(st, fields, map_self))
                            .collect(),
                    )
                })
                .collect(),
            els: els.as_ref().map(|b| {
                b.iter()
                    .map(|st| rewrite_stmt_to_frame(st, fields, map_self))
                    .collect()
            }),
        },
        Stmt::While { cond, body } => Stmt::While {
            cond: rewrite_expr_to_frame(cond, fields, map_self),
            body: body
                .iter()
                .map(|st| rewrite_stmt_to_frame(st, fields, map_self))
                .collect(),
        },
        Stmt::Unsafe(b) => Stmt::Unsafe(
            b.iter()
                .map(|st| rewrite_stmt_to_frame(st, fields, map_self))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn rewrite_expr_to_frame(e: &Expr, fields: &HashSet<String>, map_self: bool) -> Expr {
    match e {
        Expr::SelfExpr if map_self => self_field("__self"),
        Expr::Ident(n) if fields.contains(n) => self_field(n),
        Expr::Unary { op, expr } => Expr::Unary {
            op: *op,
            expr: Box::new(rewrite_expr_to_frame(expr, fields, map_self)),
        },
        Expr::Deref(inner) => Expr::Deref(Box::new(rewrite_expr_to_frame(inner, fields, map_self))),
        Expr::AddrOf(inner) => {
            Expr::AddrOf(Box::new(rewrite_expr_to_frame(inner, fields, map_self)))
        }
        Expr::Cast { expr, ty } => Expr::Cast {
            expr: Box::new(rewrite_expr_to_frame(expr, fields, map_self)),
            ty: ty.clone(),
        },
        Expr::Binary { op, lhs, rhs } => Expr::Binary {
            op: *op,
            lhs: Box::new(rewrite_expr_to_frame(lhs, fields, map_self)),
            rhs: Box::new(rewrite_expr_to_frame(rhs, fields, map_self)),
        },
        Expr::Range { lo, hi } => Expr::Range {
            lo: Box::new(rewrite_expr_to_frame(lo, fields, map_self)),
            hi: Box::new(rewrite_expr_to_frame(hi, fields, map_self)),
        },
        Expr::Index { obj, index } => Expr::Index {
            obj: Box::new(rewrite_expr_to_frame(obj, fields, map_self)),
            index: Box::new(rewrite_expr_to_frame(index, fields, map_self)),
        },
        Expr::Field { obj, name } => Expr::Field {
            obj: Box::new(rewrite_expr_to_frame(obj, fields, map_self)),
            name: name.clone(),
        },
        Expr::Call { callee, args } => Expr::Call {
            callee: Box::new(rewrite_expr_to_frame(callee, fields, map_self)),
            args: args
                .iter()
                .map(|a| rewrite_expr_to_frame(a, fields, map_self))
                .collect(),
        },
        Expr::NamedCall { callee, args } => Expr::NamedCall {
            callee: Box::new(rewrite_expr_to_frame(callee, fields, map_self)),
            args: args
                .iter()
                .map(|(k, a)| (k.clone(), rewrite_expr_to_frame(a, fields, map_self)))
                .collect(),
        },
        Expr::Method { obj, name, args } => Expr::Method {
            obj: Box::new(rewrite_expr_to_frame(obj, fields, map_self)),
            name: name.clone(),
            args: args
                .iter()
                .map(|a| rewrite_expr_to_frame(a, fields, map_self))
                .collect(),
        },
        Expr::List(xs) => Expr::List(
            xs.iter()
                .map(|x| rewrite_expr_to_frame(x, fields, map_self))
                .collect(),
        ),
        Expr::Map(kvs) => Expr::Map(
            kvs.iter()
                .map(|(k, v)| {
                    (
                        rewrite_expr_to_frame(k, fields, map_self),
                        rewrite_expr_to_frame(v, fields, map_self),
                    )
                })
                .collect(),
        ),
        Expr::IfElse { cond, then, els } => Expr::IfElse {
            cond: Box::new(rewrite_expr_to_frame(cond, fields, map_self)),
            then: Box::new(rewrite_expr_to_frame(then, fields, map_self)),
            els: Box::new(rewrite_expr_to_frame(els, fields, map_self)),
        },
        Expr::ListComp {
            elem,
            var,
            iter,
            cond,
        } => {
            let mut sub = fields.clone();
            sub.remove(var);
            Expr::ListComp {
                elem: Box::new(rewrite_expr_to_frame(elem, &sub, map_self)),
                var: var.clone(),
                iter: Box::new(rewrite_expr_to_frame(iter, fields, map_self)),
                cond: cond
                    .as_ref()
                    .map(|c| Box::new(rewrite_expr_to_frame(c, &sub, map_self))),
            }
        }
        Expr::Slice { obj, lo, hi } => Expr::Slice {
            obj: Box::new(rewrite_expr_to_frame(obj, fields, map_self)),
            lo: lo
                .as_ref()
                .map(|l| Box::new(rewrite_expr_to_frame(l, fields, map_self))),
            hi: hi
                .as_ref()
                .map(|h| Box::new(rewrite_expr_to_frame(h, fields, map_self))),
        },
        Expr::FStr(parts) => Expr::FStr(
            parts
                .iter()
                .map(|p| match p {
                    FStrPart::Expr(pe) => {
                        FStrPart::Expr(rewrite_expr_to_frame(pe, fields, map_self))
                    }
                    FStrPart::Lit(s) => FStrPart::Lit(s.clone()),
                })
                .collect(),
        ),
        Expr::Lambda { params, body } => {
            let mut sub = fields.clone();
            for p in params {
                sub.remove(p);
            }
            Expr::Lambda {
                params: params.clone(),
                body: body
                    .iter()
                    .map(|st| rewrite_stmt_to_frame(st, &mut sub, map_self))
                    .collect(),
            }
        }
        _ => e.clone(),
    }
}

// ─── Async Runtime Primitives (parsed Lumen AST) ────────────────────────────

fn inject_async_runtime(out: &mut Vec<Item>) {
    let rt_src = r##"
struct TimerFut:
    deadline: i64
    __done: bool
    __result: any
    __error: any

impl TimerFut:
    fn poll(self):
        if self.__done:
            return true
        if time.now() >= self.deadline:
            self.__done = true
            self.__result = nil
            return true
        return false

struct YieldFut:
    ticked: bool
    __done: bool
    __result: any
    __error: any

impl YieldFut:
    fn poll(self):
        if self.__done:
            return true
        if not self.ticked:
            self.ticked = true
            return false
        self.__done = true
        self.__result = nil
        return true

struct JoinFut:
    fut: any
    __done: bool
    __result: any
    __error: any

impl JoinFut:
    fn poll(self):
        if self.__done:
            return true
        if not self.fut.__done:
            if not self.fut.poll():
                return false
        self.__done = true
        self.__result = self.fut.__result
        self.__error = self.fut.__error
        return true

struct GatherFut:
    futs: any
    __done: bool
    __result: any
    __error: any

impl GatherFut:
    fn poll(self):
        if self.__done:
            return true
        let all_ok = true
        let n = len(self.futs)
        for i in 0..n:
            let f = self.futs[i]
            if not f.__done:
                if not f.poll():
                    all_ok = false
            if f.__done and f.__error != nil:
                self.__error = f.__error
                self.__done = true
                return true
        if not all_ok:
            return false
        let res = []
        for i in 0..n:
            res.push(self.futs[i].__result)
        self.__result = res
        self.__done = true
        return true

struct SelectFut:
    futs: any
    __done: bool
    __result: any
    __error: any

impl SelectFut:
    fn poll(self):
        if self.__done:
            return true
        let n = len(self.futs)
        for i in 0..n:
            let f = self.futs[i]
            if not f.__done:
                f.poll()
            if f.__done:
                if f.__error != nil:
                    self.__error = f.__error
                else:
                    self.__result = [i, f.__result]
                self.__done = true
                return true
        return false

struct AcceptFut:
    sock: i64
    __done: bool
    __result: any
    __error: any

impl AcceptFut:
    fn poll(self):
        if self.__done:
            return true
        let mask = net.poll(self.sock, 0)
        if (mask & 1) != 0:
            let c = net.accept(self.sock)
            if c >= 0:
                net.set_blocking(c, 0)
                self.__result = c
                self.__done = true
                return true
        return false

struct ConnectFut:
    host: str
    port: i64
    __done: bool
    __result: any
    __error: any

impl ConnectFut:
    fn poll(self):
        if self.__done:
            return true
        let s = net.connect(self.host, self.port)
        if s >= 0:
            net.set_blocking(s, 0)
        self.__result = s
        self.__done = true
        return true

struct ReadFut:
    sock: i64
    max_bytes: i64
    __done: bool
    __result: any
    __error: any

impl ReadFut:
    fn poll(self):
        if self.__done:
            return true
        let mask = net.poll(self.sock, 0)
        if (mask & 1) != 0:
            let chunk = net.recv(self.sock, self.max_bytes)
            if chunk == nil:
                let err = net.errno()
                if err == 10035 or err == 11 or err == 4:
                    return false
                self.__result = ""
                self.__done = true
                return true
            self.__result = chunk
            self.__done = true
            return true
        return false

struct WriteFut:
    sock: i64
    data: str
    offset: i64
    __done: bool
    __result: any
    __error: any

impl WriteFut:
    fn poll(self):
        if self.__done:
            return true
        let total = len(self.data)
        if self.offset >= total:
            self.__result = self.offset
            self.__done = true
            return true
        let mask = net.poll(self.sock, 0)
        if (mask & 2) != 0:
            let rem = self.data[self.offset:]
            let n = net.send(self.sock, rem)
            if n > 0:
                self.offset = self.offset + n
                if self.offset >= total:
                    self.__result = self.offset
                    self.__done = true
                    return true
                return false
            elif n == 0:
                self.__result = self.offset
                self.__done = true
                return true
            else:
                let err = net.errno()
                if err == 10035 or err == 11 or err == 4:
                    return false
                self.__error = f"async.tcp_write failed: errno={err}"
                self.__done = true
                return true
        return false

fn async_rt_sleep_ms(ms: i64):
    return TimerFut(time.now() + ms, false, nil, nil)

fn async_rt_yield_now():
    return YieldFut(false, false, nil, nil)

fn async_rt_spawn(fut):
    return JoinFut(fut, false, nil, nil)

fn async_rt_gather(futs):
    return GatherFut(futs, false, nil, nil)

fn async_rt_select(futs):
    return SelectFut(futs, false, nil, nil)

fn async_rt_tcp_listen(host: str, port: i64) -> i64:
    let s = net.listen(host, port)
    if s >= 0:
        net.set_blocking(s, 0)
    return s

fn async_rt_tcp_accept(sock: i64):
    return AcceptFut(sock, false, nil, nil)

fn async_rt_tcp_connect(host: str, port: i64):
    return ConnectFut(host, port, false, nil, nil)

fn async_rt_tcp_read(sock: i64, n: i64):
    return ReadFut(sock, n, false, nil, nil)

fn async_rt_tcp_write(sock: i64, data: str):
    return WriteFut(sock, data, 0, false, nil, nil)

fn async_rt_block_on(root):
    let tasks = []
    while not root.poll():
        let newly = async_take_spawns()
        for t in newly:
            tasks.push(t)
        let keep = []
        let progressed = false
        for t in tasks:
            if not t.poll():
                keep.push(t)
            else:
                progressed = true
        tasks = keep
        let more = async_take_spawns()
        for t in more:
            tasks.push(t)
            progressed = true
        if not progressed:
            time.sleep(1)
    if root.__error != nil:
        raise root.__error
    return root.__result
"##;

    let mut rt_prog = crate::parse_program(rt_src).expect("async runtime source must parse");
    // Swap internal placeholder calls `async_take_spawns` -> `#async.take_spawns` and
    // prefix public runtime symbols with `#` so they never collide with user names.
    fn rename_rt_expr(e: &mut Expr) {
        match e {
            Expr::Ident(n) => match n.as_str() {
                "TimerFut" | "YieldFut" | "JoinFut" | "GatherFut" | "SelectFut"
                | "AcceptFut" | "ConnectFut" | "ReadFut" | "WriteFut" => {
                    *n = format!("__lm_{n}");
                }
                _ => {}
            },
            Expr::Call { callee, args } => {
                if let Expr::Ident(n) = &**callee {
                    if n == "async_take_spawns" {
                        *e = Expr::Method {
                            obj: Box::new(Expr::Ident("#async".into())),
                            name: "take_spawns".into(),
                            args: Vec::new(),
                        };
                        return;
                    }
                }
                rename_rt_expr(callee);
                for a in args.iter_mut() {
                    rename_rt_expr(a);
                }
            }
            Expr::Unary { expr, .. } | Expr::Field { obj: expr, .. } => rename_rt_expr(expr),
            Expr::Binary { lhs, rhs, .. }
            | Expr::Range { lo: lhs, hi: rhs }
            | Expr::Index {
                obj: lhs,
                index: rhs,
            } => {
                rename_rt_expr(lhs);
                rename_rt_expr(rhs);
            }
            Expr::Method { obj, args, .. } => {
                rename_rt_expr(obj);
                for a in args.iter_mut() {
                    rename_rt_expr(a);
                }
            }
            Expr::List(xs) => {
                for x in xs.iter_mut() {
                    rename_rt_expr(x);
                }
            }
            Expr::Slice { obj, lo, hi } => {
                rename_rt_expr(obj);
                if let Some(l) = lo {
                    rename_rt_expr(l);
                }
                if let Some(h) = hi {
                    rename_rt_expr(h);
                }
            }
            Expr::FStr(parts) => {
                for p in parts.iter_mut() {
                    if let FStrPart::Expr(pe) = p {
                        rename_rt_expr(pe);
                    }
                }
            }
            _ => {}
        }
    }
    fn rename_rt_stmt(s: &mut Stmt) {
        match s {
            Stmt::Let { value, .. }
            | Stmt::ExprStmt(value)
            | Stmt::Return(Some(value))
            | Stmt::Raise(value) => rename_rt_expr(value),
            Stmt::Assign { target, value } => {
                rename_rt_expr(target);
                rename_rt_expr(value);
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                rename_rt_expr(cond);
                then.iter_mut().for_each(rename_rt_stmt);
                for (c, b) in elifs.iter_mut() {
                    rename_rt_expr(c);
                    b.iter_mut().for_each(rename_rt_stmt);
                }
                if let Some(b) = els {
                    b.iter_mut().for_each(rename_rt_stmt);
                }
            }
            Stmt::While { cond, body } => {
                rename_rt_expr(cond);
                body.iter_mut().for_each(rename_rt_stmt);
            }
            Stmt::For { iter, body, .. } => {
                rename_rt_expr(iter);
                body.iter_mut().for_each(rename_rt_stmt);
            }
            _ => {}
        }
    }

    for item in rt_prog.iter_mut() {
        match item {
            Item::Struct(s) => {
                s.name = format!("__lm_{}", s.name);
                for m in s.methods.iter_mut() {
                    m.body.iter_mut().for_each(rename_rt_stmt);
                }
            }
            Item::Fn(f) => {
                if let Some(rest) = f.name.strip_prefix("async_rt_") {
                    f.name = format!("__lm_async_{rest}");
                }
                f.body.iter_mut().for_each(rename_rt_stmt);
                if f.name == "__lm_async_spawn" {
                    f.body.insert(
                        0,
                        Stmt::ExprStmt(Expr::Method {
                            obj: Box::new(Expr::Ident("#async".into())),
                            name: "push_spawn".into(),
                            args: vec![Expr::Ident("fut".into())],
                        }),
                    );
                }
            }
            _ => {}
        }
    }
    out.extend(rt_prog);
}
