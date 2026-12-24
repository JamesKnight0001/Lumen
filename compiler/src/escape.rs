//! Escape analysis for arena allocation.
//!
//! Finds `let x = <list|map|struct literal/ctor>` bindings that provably never
//! escape their function, so the backend can bump-allocate them in a per-call
//! arena and free them on return instead of burdening the GC.
//!
//! Soundness over completeness: a wrong "non-escaping" verdict is a
//! use-after-free, so a binding qualifies only when EVERY use is on a tight
//! whitelist. Anything we don't understand disqualifies it (stays a heap object).
//!
//! `x` is disqualified if it is ever returned, passed to a call/method, stored
//! into another value, captured by a closure, aliased (`y = x`), or reassigned.
//! Safe positions: method receiver `x.m(..)`, index/field read or assign target,
//! `len/print/str/..` arg, `for _ in x`, and plain reads in arithmetic/conditions.

use crate::builtin_names::{IS_STRUCT, IS_VARIANT};
use crate::ast::{BinOp, Expr, FStrPart, Item, Program, Stmt};
use std::collections::HashSet;

/// (function name, local name) pairs whose init collection may be arena-placed.
/// Name-keyed: any reassigned/shadowed binding is disqualified, so a name maps
/// to exactly one alloc.
pub type ArenaSet = HashSet<(String, String)>;

/// Methods that never retain their list/map receiver past the call.
fn safe_method(name: &str) -> bool {
    matches!(
        name,
        "push"
            | "pop"
            | "get"
            | "set"
            | "keys"
            | "values"
            | "items"
            | "has"
            | "remove"
            | "clear"
            | "len"
            | "contains"
            | "sort"
            | "reverse"
            | "index"
            | "find"
            | "count"
    )
}

/// Free builtins that take the value but don't store it.
fn safe_builtin(name: &str) -> bool {
    matches!(
        name,
        "len" | "print" | "println" | "str" | "type" | "drop" | "repr" | IS_STRUCT | IS_VARIANT
    )
}

pub fn analyze(prog: &Program) -> ArenaSet {
    let mut out = ArenaSet::new();
    // `let x = Name(...)` for a struct Name is a fresh alloc like a list literal.
    let structs: HashSet<String> = prog
        .iter()
        .filter_map(|i| match i {
            Item::Struct(s) => Some(s.name.clone()),
            _ => None,
        })
        .collect();
    // Free functions only, keyed by name (matches llvmgen's ctx.func). Struct
    // methods are skipped: dispatch can alias their locals beyond what this
    // intra-procedural pass sees, so they stay on the heap.
    let operators = prog.iter().any(|item| {
        matches!(item, Item::Struct(s) if s.methods.iter().any(|m| crate::ast::dunder_op_id(&m.name).is_some()))
    });
    for item in prog {
        if let Item::Fn(f) = item {
            analyze_fn(&f.name, &f.body, &structs, operators, &mut out);
        }
    }
    out
}

/// What a candidate was initialized with. A list/map value can only ever
/// dispatch to collection builtins; a struct value dispatches to user methods,
/// which may retain `self` no matter what they are called (P3-01).
#[derive(Clone, Copy, PartialEq, Eq)]
enum AllocKind {
    Collection,
    Struct,
}

fn analyze_fn(fname: &str, body: &[Stmt], structs: &HashSet<String>, operators: bool, out: &mut ArenaSet) {
    let mut candidates: Vec<(String, AllocKind)> = Vec::new();
    collect_candidates(body, structs, &mut candidates, false);

    // A candidate qualifies only if no use escapes and it's bound exactly once.
    for (name, kind) in &candidates {
        let mut esc = Escapes {
            name,
            kind: *kind,
            operators,
            escaped: false,
            assigns: 0,
        };
        esc.walk_block(body);
        if !esc.escaped && esc.assigns <= 1 {
            out.insert((fname.to_string(), name.clone()));
        }
    }
}

/// A list/map literal, comprehension, or struct ctor `Name(...)`: a fresh heap
/// object we could arena-place.
fn fresh_alloc(e: &Expr, structs: &HashSet<String>) -> Option<AllocKind> {
    match e {
        Expr::List(_) | Expr::Map(_) | Expr::ListComp { .. } => Some(AllocKind::Collection),
        Expr::Call { callee, .. } | Expr::NamedCall { callee, .. } => {
            matches!(&**callee, Expr::Ident(n) if structs.contains(n))
                .then_some(AllocKind::Struct)
        }
        _ => None,
    }
}

fn collect_candidates(
    body: &[Stmt],
    structs: &HashSet<String>,
    out: &mut Vec<(String, AllocKind)>,
    in_loop: bool,
) {
    for s in body {
        match s {
            Stmt::Let { name, value, .. } => {
                // Safety gate (LB-06): the arena frame is reset only on function
                // return, so a per-iteration allocation would accumulate for the
                // whole loop. Loop-local candidates stay on the GC heap until
                // per-iteration frames land.
                if !in_loop {
                    if let Some(kind) = fresh_alloc(value, structs) {
                        out.push((name.clone(), kind));
                    }
                }
            }
            Stmt::If {
                then, elifs, els, ..
            } => {
                collect_candidates(then, structs, out, in_loop);
                for (_, b) in elifs {
                    collect_candidates(b, structs, out, in_loop);
                }
                if let Some(b) = els {
                    collect_candidates(b, structs, out, in_loop);
                }
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } => {
                collect_candidates(body, structs, out, true)
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                collect_candidates(body, structs, out, in_loop);
                collect_candidates(catch_body, structs, out, in_loop);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                collect_candidates(body, structs, out, in_loop)
            }
            _ => {}
        }
    }
}

struct Escapes<'a> {
    name: &'a str,
    kind: AllocKind,
    /// A struct of the program has operator methods, which may keep an operand.
    operators: bool,
    escaped: bool,
    assigns: usize,
}

impl Escapes<'_> {
    /// `e` is an operand or an index: an operator method may get and keep it.
    fn walk_operand(&mut self, e: &Expr) {
        if self.operators && matches!(e, Expr::Ident(n) if n == self.name) {
            self.escaped = true;
        }
        self.walk_expr(e);
    }

    fn walk_block(&mut self, body: &[Stmt]) {
        for s in body {
            self.walk_stmt(s);
        }
    }

    fn walk_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let { name, value, .. } => {
                // Any aliasing/wrapping RHS (`let y = x`, `let p = &x`, `let y = x as ptr`,
                // `let y = x ?? nil`, etc.) escapes x. Wait until after walk_expr checks
                // call args/expressions, while also catching direct/conditional forwarding.
                let pure_read = matches!(
                    value,
                    Expr::Ident(_) | Expr::AddrOf(_) | Expr::Cast { .. } | Expr::Binary { .. } | Expr::IfElse { .. }
                );
                if pure_read
                    && self.mentions(value)
                    && !matches!(value, Expr::Binary { op, .. } if matches!(
                        op,
                        BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
                        | BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                        | BinOp::In | BinOp::NotIn
                    ))
                {
                    self.escaped = true;
                }
                self.walk_expr(value);
                // a later `let x = ...` rebinds our name; count it as an assign.
                if name == self.name {
                    self.assigns += 1;
                }
            }
            Stmt::Assign { target, value } => {
                if let Expr::Ident(t) = target {
                    if t == self.name {
                        self.assigns += 1;
                    }
                }
                if !matches!(target, Expr::Ident(t) if t == self.name) && self.mentions(value) {
                    let is_scalar_op = matches!(
                        value,
                        Expr::Binary { op, .. } if matches!(
                            op,
                            BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
                            | BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                            | BinOp::In | BinOp::NotIn
                        )
                    );
                    if !is_scalar_op
                        && matches!(
                            value,
                            Expr::Ident(_) | Expr::AddrOf(_) | Expr::Cast { .. } | Expr::Binary { .. } | Expr::IfElse { .. }
                        )
                    {
                        self.escaped = true;
                    }
                }
                self.check_store(target, value);
                self.walk_target(target);
                self.walk_expr(value);
            }
            Stmt::DerefAssign { ptr, value } => {
                if self.mentions(ptr) || self.mentions(value) {
                    self.escaped = true;
                }
                self.walk_expr(ptr);
                self.walk_expr(value);
            }
            Stmt::ExprStmt(e) => self.walk_expr(e),
            Stmt::Return(Some(e)) => {
                if self.mentions(e) {
                    self.escaped = true;
                }
                self.walk_expr(e);
            }
            Stmt::Yield(Some(e)) => {
                self.walk_expr(e);
            }
            Stmt::Return(None) | Stmt::Yield(None) => {}
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.walk_expr(cond);
                self.walk_block(then);
                for (c, b) in elifs {
                    self.walk_expr(c);
                    self.walk_block(b);
                }
                if let Some(b) = els {
                    self.walk_block(b);
                }
            }
            Stmt::While { cond, body } => {
                self.walk_expr(cond);
                self.walk_block(body);
            }
            Stmt::For { iter, body, .. } => {
                // `for _ in x` is a safe read; x inside a bigger iter is checked.
                if !matches!(iter, Expr::Ident(n) if n == self.name) {
                    self.walk_expr(iter);
                }
                self.walk_block(body);
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                self.walk_block(body);
                self.walk_block(catch_body);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => self.walk_block(body),
            Stmt::Raise(e) => {
                if self.mentions(e) {
                    self.escaped = true;
                }
                self.walk_expr(e);
            }
            Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
        }
    }

    // store of x into another object's slot/field -> escape (x into itself is ok)
    fn check_store(&mut self, target: &Expr, value: &Expr) {
        let stores_x = matches!(value, Expr::Ident(n) if n == self.name) || self.mentions(value);
        if !stores_x {
            return;
        }
        match target {
            Expr::Index { obj, .. } | Expr::Field { obj, .. } if !matches!(&**obj, Expr::Ident(n) if n == self.name) =>
            {
                self.escaped = true;
            }
            _ => {}
        }
    }

    fn walk_target(&mut self, target: &Expr) {
        match target {
            Expr::Index { obj, index } => {
                // x[i] = .. : obj==x is a safe in-place write; still walk index.
                if !matches!(&**obj, Expr::Ident(n) if n == self.name) {
                    self.walk_expr(obj);
                }
                self.walk_expr(index);
            }
            Expr::Field { obj, .. } => {
                if !matches!(&**obj, Expr::Ident(n) if n == self.name) {
                    self.walk_expr(obj);
                }
            }
            _ => self.walk_expr(target),
        }
    }

    /// Does this expression mention our name anywhere (for return/raise/store)?
    fn mentions(&self, e: &Expr) -> bool {
        match e {
            Expr::Ident(n) => n == self.name,
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Cast { expr, .. } => self.mentions(expr),
            Expr::InlineAsm { inputs, .. } => inputs.iter().any(|a| self.mentions(a)),
            Expr::Binary { lhs, rhs, .. } => self.mentions(lhs) || self.mentions(rhs),
            Expr::Index { obj, index } => self.mentions(obj) || self.mentions(index),
            Expr::Slice { obj, lo, hi } => {
                self.mentions(obj)
                    || lo.as_ref().is_some_and(|x| self.mentions(x))
                    || hi.as_ref().is_some_and(|x| self.mentions(x))
            }
            Expr::Field { obj, .. } => self.mentions(obj),
            Expr::Call { callee, args } => {
                self.mentions(callee) || args.iter().any(|a| self.mentions(a))
            }
            Expr::Method { obj, args, .. } => {
                self.mentions(obj) || args.iter().any(|a| self.mentions(a))
            }
            Expr::List(xs) => xs.iter().any(|x| self.mentions(x)),
            Expr::Map(kv) => kv.iter().any(|(k, v)| self.mentions(k) || self.mentions(v)),
            Expr::Range { lo, hi } => self.mentions(lo) || self.mentions(hi),
            Expr::NamedCall { callee, args } => {
                self.mentions(callee) || args.iter().any(|(_, a)| self.mentions(a))
            }
            Expr::ListComp {
                var,
                elem,
                iter,
                cond,
            } => {
                self.mentions(iter)
                    || (var != self.name
                        && (self.mentions(elem) || cond.as_ref().is_some_and(|c| self.mentions(c))))
            }
            Expr::FStr(parts) => parts.iter().any(|p| match p {
                FStrPart::Expr(pe) => self.mentions(pe),
                _ => false,
            }),
            Expr::Closure { fn_name, captures } => {
                fn_name == self.name || captures.iter().any(|c| self.mentions(c))
            }
            Expr::Lambda { params, body } => {
                !params.iter().any(|p| p == self.name) && body.iter().any(|_| true)
            }
            Expr::TypeApp { callee, .. } => self.mentions(callee),
            Expr::IfElse { cond, then, els } => {
                self.mentions(cond) || self.mentions(then) || self.mentions(els)
            }
            _ => false,
        }
    }

    fn walk_expr(&mut self, e: &Expr) {
        match e {
            // A plain Ident read (arithmetic/condition) is safe; escapes are
            // flagged at the specific escaping sites below.
            Expr::Ident(_)
            | Expr::Int(_)
            | Expr::Float(_)
            | Expr::Str(_)
            | Expr::ByteStr(_)
            | Expr::Utf16Str(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Zeroed
            | Expr::SelfExpr => {}

            Expr::AddrOf(expr) | Expr::Cast { expr, .. } => {
                if self.mentions(expr) {
                    self.escaped = true;
                }
                self.walk_expr(expr);
            }
            Expr::Unary { expr, .. } | Expr::Deref(expr) | Expr::Await(expr) => {
                self.walk_expr(expr);
            }
            Expr::InlineAsm { inputs, .. } => {
                for a in inputs {
                    self.walk_expr(a);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.walk_operand(lhs);
                self.walk_operand(rhs);
            }
            // Passing x to any call escapes, unless it's a non-retaining builtin.
            Expr::Call { callee, args } => {
                let runs_methods = self.operators && self.kind == AllocKind::Struct;
                let safe = !runs_methods && matches!(&**callee, Expr::Ident(n) if safe_builtin(n));
                for a in args {
                    if !safe && self.mentions(a) {
                        self.escaped = true;
                    }
                    self.walk_expr(a);
                }
                self.walk_expr(callee);
            }
            Expr::NamedCall { callee, args } => {
                for (_, a) in args {
                    if self.mentions(a) {
                        self.escaped = true;
                    }
                }
                self.walk_expr(callee);
            }
            // x.method(args): receiver is safe only for non-retaining builtins.
            // A struct receiver may call a *user* method that retains `self`
            // under any name, including a builtin name, so every method call on
            // a struct candidate disqualifies it (P3-01). Args always escape.
            Expr::Method { obj, name, args } => {
                let recv_x = matches!(&**obj, Expr::Ident(n) if n == self.name);
                if recv_x && (self.kind == AllocKind::Struct || !safe_method(name)) {
                    self.escaped = true;
                }
                if !recv_x {
                    self.walk_expr(obj);
                }
                for a in args {
                    if self.mentions(a) {
                        self.escaped = true;
                    }
                    self.walk_expr(a);
                }
            }
            Expr::Field { obj, .. } => {
                if !matches!(&**obj, Expr::Ident(n) if n == self.name) {
                    self.walk_expr(obj);
                }
            }
            Expr::Index { obj, index } => {
                if !matches!(&**obj, Expr::Ident(n) if n == self.name) {
                    self.walk_expr(obj);
                }
                self.walk_operand(index);
            }
            Expr::Slice { obj, lo, hi } => {
                if !matches!(&**obj, Expr::Ident(n) if n == self.name) {
                    self.walk_expr(obj);
                }
                if let Some(x) = lo {
                    self.walk_expr(x);
                }
                if let Some(x) = hi {
                    self.walk_expr(x);
                }
            }
            // Storing x into a fresh literal escapes (the literal may leave).
            Expr::List(xs) => {
                for x in xs {
                    if self.mentions(x) {
                        self.escaped = true;
                    }
                }
            }
            Expr::Map(kv) => {
                for (k, v) in kv {
                    if self.mentions(k) || self.mentions(v) {
                        self.escaped = true;
                    }
                }
            }
            Expr::Range { lo, hi } => {
                self.walk_expr(lo);
                self.walk_expr(hi);
            }
            Expr::IfElse { cond, then, els } => {
                // x as a branch result flows out -> escape.
                if self.mentions(then) || self.mentions(els) {
                    self.escaped = true;
                }
                self.walk_expr(cond);
            }
            Expr::ListComp {
                elem, iter, cond, ..
            } => {
                if self.mentions(elem) {
                    self.escaped = true;
                }
                self.walk_expr(iter);
                if let Some(c) = cond {
                    self.walk_expr(c);
                }
            }
            Expr::FStr(parts) => {
                for p in parts {
                    if let FStrPart::Expr(e) = p {
                        self.walk_expr(e);
                    }
                }
            }
            // Any lambda may capture x; a closure escapes only if it captures x.
            Expr::Lambda { .. } => {
                self.escaped = true;
            }
            Expr::Closure { captures, .. } => {
                if captures.iter().any(|c| self.mentions(c)) {
                    self.escaped = true;
                }
            }
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } | Expr::TypeApp { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::analyze;
    use crate::{lexer, parser};

    #[test]
    fn list_insert_disables_arena_allocation() {
        let toks =
            lexer::Lexer::new("fn f():\n    let xs = [1]\n    xs.insert(0, 2)\n    return nil\n")
                .tokenize()
                .expect("lex");
        let prog = parser::Parser::new(toks).parse_program().expect("parse");
        assert!(!analyze(&prog).contains(&("f".into(), "xs".into())));
    }

    #[test]
    fn an_operator_method_may_keep_its_operand() {
        let src = |method: &str| {
            format!("struct H:\n    v: any\nimpl H:\n    fn {method}(self, other):\n        self.v = other\n        return self\nfn f(h):\n    let xs = [1]\n    let t = h + xs\n    return nil\n")
        };
        let set = |src: String| {
            let toks = lexer::Lexer::new(&src).tokenize().expect("lex");
            analyze(&parser::Parser::new(toks).parse_program().expect("parse"))
        };
        assert!(!set(src("__add__")).contains(&("f".into(), "xs".into())));
        assert!(set(src("add")).contains(&("f".into(), "xs".into())));
    }

    #[test]
    fn user_method_on_struct_receiver_disables_arena_allocation() {
        // P3-01: `len` is a whitelisted builtin name, but `Holder.len` is a user
        // method that can retain `self`; the struct candidate must stay on the
        // GC heap. A list candidate with the same call is still eligible.
        let src = "struct H:\n    v: int\nimpl H:\n    fn len(self):\n        return self.v\nfn f():\n    let h = H(1)\n    h.len()\n    let xs = [1]\n    xs.len()\n    return nil\n";
        let toks = lexer::Lexer::new(src).tokenize().expect("lex");
        let prog = parser::Parser::new(toks).parse_program().expect("parse");
        let set = analyze(&prog);
        assert!(!set.contains(&("f".into(), "h".into())));
        assert!(set.contains(&("f".into(), "xs".into())));
    }
}
