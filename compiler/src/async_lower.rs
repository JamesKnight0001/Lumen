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

mod await_order;
mod comprehensions;
mod frames;
mod runtime;
use runtime::*;

pub fn lower_program(prog: &mut Program) -> Result<(), CompileError> {
    lower_program_inner(prog).map_err(CompileError::Parse)
}

struct Lowerer {
    counter: usize,
    extra_items: Vec<Item>,
    uses_async: bool,
    has_generators: bool,
    /// The program has an `async fn main`.
    has_async_main: bool,
    /// The `static mut` names, which any function that runs can change.
    mutable_statics: HashSet<String>,
}

impl Lowerer {
    fn new() -> Self {
        Self {
            counter: 0,
            extra_items: Vec::new(),
            uses_async: false,
            has_generators: false,
            has_async_main: false,
            mutable_statics: HashSet::new(),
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
        // A map comprehension is a call of a lambda; its `await`s are its own.
        Expr::Call { callee, args } if comprehensions::is_comprehension_call(callee) => {
            matches!(&**callee, Expr::Lambda { body, .. } if stmt_list_has_await(body))
                || args.iter().any(expr_has_await)
        }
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
            Item::Static {
                name, mutable: true, ..
            } => {
                low.mutable_statics.insert(name.clone());
            }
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

    low.has_async_main = prog
        .iter()
        .any(|item| matches!(item, Item::Fn(f) if f.is_async && f.name == "main"));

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
                            line: 0,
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
                // `main` of an `async fn main` already waits for it and gives
                // its value, so awaiting that value again would fail.
                if self.has_async_main
                    && matches!(&**inner, Expr::Call { callee, .. }
                        if matches!(&**callee, Expr::Ident(n) if n == "main"))
                {
                    let call = std::mem::replace(&mut **inner, Expr::Nil);
                    *e = call;
                    return Ok(());
                }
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
                if comprehensions::is_comprehension_call(callee) {
                    // The lambda of a map comprehension is part of the
                    // function around it, not a function of its own.
                    if let Expr::Lambda { body, .. } = &mut **callee {
                        for st in body.iter_mut() {
                            self.rewrite_async_calls_stmt(st, in_async)?;
                        }
                    }
                } else {
                    self.rewrite_async_calls_expr(callee, in_async)?;
                }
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
            rhs: Box::new(Expr::Str(std::sync::Arc::new("map".into()))),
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
                    rhs: Box::new(Expr::Str(std::sync::Arc::new("struct".into()))),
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
        line: 0,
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
