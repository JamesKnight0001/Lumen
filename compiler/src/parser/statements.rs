//! Statements, patterns and `match`.

use super::*;

/// Why nothing can be stored in `e`, or `None` for a name, a field, an element
/// or what a pointer points at.
fn not_a_place(e: &Expr) -> Option<&'static str> {
    Some(match e {
        Expr::Ident(_) | Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_) => return None,
        Expr::List(_) => "write the names before `=` without brackets, as in `a, b = b, a`",
        Expr::Slice { .. } => "a slice cannot be assigned to; assign the elements one by one, or build a new list",
        Expr::Call { callee, .. } if matches!(&**callee, Expr::Ident(n) if n == "#opt_field") => {
            "nothing can be stored through `?.`; test the value with `!= nil` first and write `.`"
        }
        Expr::Call { callee, .. } if matches!(&**callee, Expr::Ident(n) if n == "__slice") => {
            "a slice cannot be assigned to; assign the elements one by one, or build a new list"
        }
        Expr::Call { .. } | Expr::Method { .. } | Expr::NamedCall { .. } => {
            "the result of a call cannot be assigned to; write `==` to compare"
        }
        Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::FStr(_) | Expr::Bool(_) | Expr::Nil => {
            "a value cannot be assigned to; the name stands before `=`, as in `x = 1`, and `==` compares"
        }
        Expr::SelfExpr => "`self` cannot be assigned to; assign its fields, as in `self.x = 1`",
        _ => "only a name, a field or an element can stand before `=`; write `==` to compare",
    })
}

impl Parser {
    /// True if the file seems to give `name` to a value or a function: it
    /// follows `fn`, `let`, `mut`, `for`, `import`, `(` or `,`.
    fn declares_name(&self, name: &str) -> bool {
        self.toks.windows(2).any(|pair| {
            matches!(
                pair[0].tok,
                Tok::Fn | Tok::Let | Tok::Mut | Tok::For | Tok::Import | Tok::LParen | Tok::Comma
            ) && matches!(&pair[1].tok, Tok::Ident(n) if n == name)
        })
    }

    /// The start of the block after a `:` that ends its line.
    pub(super) fn open_block(&mut self) -> PResult<()> {
        let colon = self.pos.saturating_sub(1);
        self.expect(&Tok::Newline)?;
        if self.eat(&Tok::Indent) {
            return Ok(());
        }
        Err(match self.peek() {
            Tok::Eof | Tok::Dedent => format!(
                "{}: expected an indented block after this `:`, found {}; `pass` is a block that does nothing",
                self.place(colon),
                self.peek()
            ),
            found => format!(
                "{}: expected an indented block after the `:` on line {}, found {found}; indent this line",
                self.place(self.pos),
                crate::srcmap::decode(self.toks[colon].line).1
            ),
        })
    }

    /// The body of a function.
    pub(super) fn function_body(&mut self) -> PResult<Vec<Stmt>> {
        let around = (self.in_fn, self.in_loop);
        (self.in_fn, self.in_loop) = (true, false);
        let body = self.parse_body();
        (self.in_fn, self.in_loop) = around;
        body
    }

    /// The body of a loop.
    fn loop_body(&mut self) -> PResult<Vec<Stmt>> {
        let around = std::mem::replace(&mut self.in_loop, true);
        let body = self.parse_simple_body();
        self.in_loop = around;
        body
    }

    /// The error for `break`, `continue`, `return` or `yield` where nothing
    /// can be left.
    fn check_jump(&self, word: &str, allowed: bool, of: &str) -> PResult<()> {
        if allowed {
            return Ok(());
        }
        let help = match of {
            "loop" => "it belongs into the block of a `for` or `while`",
            _ => "it belongs into the body of a `fn`",
        };
        Err(format!("{}: {word} outside {of}; {help}", self.place(self.pos)))
    }

    /// The error for a statement that cannot start here.
    fn check_start(&self) -> PResult<()> {
        let word = match self.peek() {
            Tok::Indent => {
                return Err(format!(
                    "{}: this line is indented more than the lines around it, but no `:` above it starts a block; indent it like them",
                    self.place(self.pos)
                ))
            }
            Tok::Else => "else",
            Tok::Elif => "elif",
            Tok::Catch => "catch",
            Tok::Case => "case",
            Tok::Ident(s)
                if s == "finally" && self.toks.get(self.pos + 1).is_some_and(|t| t.tok == Tok::Colon) =>
            {
                "finally"
            }
            _ => return Ok(()),
        };
        // The statement above it that is indented the same.
        let start = self.toks[self.pos].start;
        let above = (0..self.pos).rev().find(|&i| {
            let first = i == 0 || matches!(self.toks[i - 1].tok, Tok::Newline | Tok::Indent | Tok::Dedent);
            first && self.toks[i].start == start && !matches!(self.toks[i].tok, Tok::Newline | Tok::Indent | Tok::Dedent)
        });
        let above = above.map(|i| &self.toks[i].tok);
        let help = match (word, above) {
            ("else", Some(Tok::For | Tok::While)) => {
                "a loop has no `else` in Lumen; set a variable before `break` and test it after the loop"
            }
            ("else" | "elif", _) => "it needs an `if` above it that is indented the same",
            ("case", _) => "it needs a `match x:` above it, and is indented more than that line",
            _ => "it needs a `try:` above it that is indented the same",
        };
        Err(format!("{}: `{word}` has nothing to belong to; {help}", self.place(self.pos)))
    }

    pub(super) fn parse_block(&mut self) -> PResult<Vec<Stmt>> {
        self.open_block()?;
        let consts = self.local_consts.len();
        let mut stmts = Vec::new();
        while !self.check(&Tok::Dedent) && !self.check(&Tok::Eof) {
            self.skip_newlines();
            if self.check(&Tok::Dedent) || self.check(&Tok::Eof) {
                break;
            }
            stmts.push(Stmt::SrcLine(self.line() as u32));
            let s = self.parse_stmt()?;
            stmts.append(&mut self.mprelude);
            stmts.push(s);
            self.skip_newlines();
        }
        self.expect(&Tok::Dedent)?;
        self.close_consts(consts, &stmts)?;
        Ok(stmts)
    }

    /// The body after a `:`: an indented block, or the statements on the rest of
    /// the line, as in `if x: print(1)`. A statement with a block of its own can
    /// stand there only after `fn` and `case`.
    pub(super) fn parse_body(&mut self) -> PResult<Vec<Stmt>> {
        if self.check(&Tok::Newline) {
            return self.parse_block();
        }
        let consts = self.local_consts.len();
        let mut out = Vec::new();
        loop {
            out.push(Stmt::SrcLine(self.line() as u32));
            let stmt = self.parse_stmt()?;
            out.append(&mut self.mprelude);
            out.push(stmt);
            while self.eat(&Tok::Semi) {}
            if self.starts_new_line() || matches!(self.peek(), Tok::Newline | Tok::Dedent | Tok::Eof) {
                break;
            }
        }
        self.skip_newlines();
        self.close_consts(consts, &out)?;
        Ok(out)
    }

    /// The body after the `:` of `if`, `for`, `try` and the like. On the same
    /// line it holds simple statements only, so an `else` below it can belong
    /// to nothing else.
    fn parse_simple_body(&mut self) -> PResult<Vec<Stmt>> {
        let next = self.toks.get(self.pos + 1).map(|t| &t.tok);
        let has_block = match self.peek() {
            Tok::If | Tok::Match | Tok::While | Tok::For | Tok::Try => true,
            Tok::Unsafe | Tok::Defer | Tok::ErrDefer => next == Some(&Tok::Colon),
            Tok::Fn => matches!(next, Some(Tok::Ident(_))),
            Tok::Ident(s) => s == "parallel" && next == Some(&Tok::For),
            _ => false,
        };
        if has_block {
            return Err(format!(
                "{}: {} has a block of its own and cannot stand on the line of another `:`; put it on the next line, indented",
                self.place(self.pos),
                self.peek()
            ));
        }
        self.parse_body()
    }

    /// Whether the last token ended a line, so that the next one starts a new one.
    fn starts_new_line(&self) -> bool {
        self.pos > 0 && matches!(self.toks[self.pos - 1].tok, Tok::Newline | Tok::Dedent)
    }

    pub(super) fn parse_stmt(&mut self) -> PResult<Stmt> {
        // Compound statements own their block (and its Dedent), so they're
        // self-terminating and return early. Leaf statements build `stmt` and
        // fall through to a shared end-of-line check that rejects trailing junk.
        self.check_start()?;
        let stmt = match self.peek() {
            Tok::Fn if matches!(self.toks.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Ident(_))) => {
                return self.nested_fn();
            }
            Tok::Ident(_) if self.at_pass() => {
                self.advance();
                Stmt::ExprStmt(Expr::Nil)
            }
            Tok::If => return self.parse_if(),
            Tok::Match => return self.parse_match(),
            Tok::While => {
                self.advance();
                if self.eat(&Tok::Let) {
                    let (target, _, vn, bnames) = self.parse_enum_pat_head()?;
                    self.expect(&Tok::Assign)?;
                    let rhs = self.parse_expr()?;
                    self.expect(&Tok::Colon)?;
                    let mut then = self.loop_body()?;
                    let tname = format!("#wl{}", self.mtemp);
                    self.mtemp += 1;
                    let subref = Expr::Ident(tname.clone());
                    for (idx, bn) in bnames.into_iter().enumerate().rev() {
                        if bn != "_" {
                            then.insert(
                                0,
                                Stmt::Let {
                                    name: bn,
                                    mutable: false,
                                    ty: Type::Unknown,
                                    value: Expr::Field {
                                        obj: Box::new(subref.clone()),
                                        name: crate::typecheck::payload_field(idx),
                                    },
                                },
                            );
                        }
                    }
                    let cond = Expr::Call {
                        callee: Box::new(Expr::Ident("#enum_is".into())),
                        args: vec![subref, target, Expr::Str(std::sync::Arc::new(vn.into()))],
                    };
                    let loop_body = vec![
                        Stmt::Let {
                            name: tname,
                            mutable: false,
                            ty: Type::Unknown,
                            value: rhs,
                        },
                        Stmt::If {
                            cond,
                            then,
                            elifs: Vec::new(),
                            els: Some(vec![Stmt::Break]),
                        },
                    ];
                    return Ok(Stmt::While {
                        cond: Expr::Bool(true),
                        body: loop_body,
                    });
                }
                let cond = self.parse_expr()?;
                self.expect(&Tok::Colon)?;
                let body = self.loop_body()?;
                return Ok(Stmt::While { cond, body });
            }
            Tok::Ident(s)
                if s == "parallel"
                    && self
                        .toks
                        .get(self.pos + 1)
                        .is_some_and(|t| t.tok == Tok::For) =>
            {
                self.advance(); // parallel
                self.advance(); // for
                let var = self.ident()?;
                self.expect(&Tok::In)?;
                let iter = self.parse_expr()?;
                self.expect(&Tok::Colon)?;
                let body = self.loop_body()?;
                let Expr::Range { lo, hi } = iter else {
                    return Err(format!(
                        "{}: parallel for requires a `lo..hi` range",
                        self.place(self.pos)
                    ));
                };
                let lo_nm = format!("#plo{}", self.mtemp);
                let hi_nm = format!("#phi{}", self.mtemp);
                self.mtemp += 1;
                return Ok(Stmt::ExprStmt(Expr::Method {
                    obj: Box::new(Expr::Ident("parallel".into())),
                    name: "for_range".into(),
                    args: vec![
                        *lo,
                        *hi,
                        Expr::Lambda {
                            params: vec![lo_nm.clone(), hi_nm.clone()],
                            body: vec![Stmt::For {
                                var,
                                iter: Expr::Range {
                                    lo: Box::new(Expr::Ident(lo_nm)),
                                    hi: Box::new(Expr::Ident(hi_nm)),
                                },
                                body,
                            }],
                        },
                        Expr::Int(0),
                    ],
                }));
            }
            Tok::For => {
                self.advance();
                let mut names = self.parse_names()?;
                // `for a, b in xs:` destructures each element into a, b, ...
                if names.names.len() > 1 {
                    self.expect(&Tok::In)?;
                    let iter = self.parse_expr()?;
                    self.expect(&Tok::Colon)?;
                    let mut body = self.loop_body()?;
                    // Bind the loop temp's elements at the top of the body.
                    let t = format!("#d{}", self.mtemp);
                    self.mtemp += 1;
                    let mut binds = Vec::with_capacity(names.names.len());
                    let mut parts = t.clone();
                    if names.rest.is_some() {
                        parts.push_str("_parts");
                        binds.push(Stmt::Let {
                            name: parts.clone(),
                            mutable: false,
                            ty: Type::Unknown,
                            value: names.split(Expr::Ident(t.clone())),
                        });
                    }
                    for (i, n) in names.names.into_iter().enumerate() {
                        binds.push(Stmt::Let {
                            name: n,
                            mutable: false,
                            ty: Type::Unknown,
                            value: Expr::Index {
                                obj: Box::new(Expr::Ident(parts.clone())),
                                index: Box::new(Expr::Int(i as i64)),
                            },
                        });
                    }
                    binds.append(&mut body);
                    return Ok(Stmt::For {
                        var: t,
                        iter,
                        body: binds,
                    });
                }
                self.expect(&Tok::In)?;
                let iter = self.parse_expr()?;
                self.expect(&Tok::Colon)?;
                let body = self.loop_body()?;
                let var = names.names.remove(0);
                return Ok(Stmt::For { var, iter, body });
            }
            Tok::Unsafe => {
                self.advance();
                self.expect(&Tok::Colon)?;
                let body = self.parse_simple_body()?;
                return Ok(Stmt::Unsafe(body));
            }
            Tok::Defer | Tok::ErrDefer => {
                let is_err = matches!(self.advance(), Tok::ErrDefer);
                let body = if self.eat(&Tok::Colon) {
                    self.parse_simple_body()?
                } else {
                    let line = self.line() as u32;
                    let s = self.parse_stmt()?;
                    let mut v = vec![Stmt::SrcLine(line)];
                    v.append(&mut self.mprelude);
                    v.push(s);
                    v
                };
                return Ok(if is_err {
                    Stmt::ErrDefer(body)
                } else {
                    Stmt::Defer(body)
                });
            }
            Tok::Try => {
                let start = self.pos;
                self.advance();
                self.expect(&Tok::Colon)?;
                let body = self.parse_simple_body()?;
                self.skip_newlines();
                let has_catch = self.check(&Tok::Catch);
                let (catch_var, catch_body) = if has_catch {
                    self.advance();
                    let cv = self.ident()?;
                    self.expect(&Tok::Colon)?;
                    let cb = self.parse_simple_body()?;
                    self.skip_newlines();
                    (cv, cb)
                } else {
                    let ev = format!("#fin_r_{}", self.mtemp);
                    self.mtemp += 1;
                    (ev.clone(), vec![Stmt::Raise(Expr::Ident(ev))])
                };
                let next = self.toks.get(self.pos + 1).map(|t| &t.tok);
                if matches!(self.peek(), Tok::Ident(s) if s == "finally") && next == Some(&Tok::Newline) {
                    self.advance();
                    self.expect(&Tok::Colon)?;
                }
                if matches!(self.peek(), Tok::Ident(s) if s == "finally")
                    && matches!(self.toks.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Colon))
                {
                    self.advance();
                    self.expect(&Tok::Colon)?;
                    let fin_body = self.parse_simple_body()?;
                    let mut try_stmt = Stmt::Try {
                        body,
                        catch_var,
                        catch_body,
                    };
                    inject_finally_stmt(&mut try_stmt, &fin_body, &mut self.mtemp);
                    let err_var = format!("#fin_e_{}", self.mtemp);
                    self.mtemp += 1;
                    let mut fin_rethrow = fin_body.clone();
                    fin_rethrow.push(Stmt::Raise(Expr::Ident(err_var.clone())));
                    let mut wrapped = vec![Stmt::Try {
                        body: vec![try_stmt],
                        catch_var: err_var,
                        catch_body: fin_rethrow,
                    }];
                    wrapped.extend(fin_body);
                    return Ok(Stmt::If {
                        cond: Expr::Bool(true),
                        then: wrapped,
                        elifs: Vec::new(),
                        els: None,
                    });
                }
                if !has_catch {
                    let except = matches!(self.peek(), Tok::Ident(w) if w == "except" || w == "rescue");
                    return Err(format!(
                        "{}: expected `catch` or `finally` after this `try`; add `catch e:` and a block below it",
                        self.place(if except { self.pos } else { start })
                    ));
                }
                return Ok(Stmt::Try {
                    body,
                    catch_var,
                    catch_body,
                });
            }
            Tok::Const => self.parse_local_const()?,
            Tok::Let | Tok::Mut => {
                let mutable = matches!(self.advance(), Tok::Mut);
                let mut names = self.parse_names()?;
                // Destructuring: `let a, b, ... = expr` binds each element of a
                // list/tuple-shaped RHS. Lowered here to a temp + indexed lets
                // (parser-only, so backends stay byte-identical).
                if names.names.len() > 1 {
                    self.expect(&Tok::Assign)?;
                    let value = self.value_for(&names)?;
                    let stmt = self.lower_destructure(names.names, value, mutable)?;
                    self.end_stmt()?;
                    return Ok(stmt);
                }
                let name = names.names.remove(0);
                let ty = if self.eat(&Tok::Colon) {
                    self.parse_type()?
                } else {
                    Type::Unknown
                };
                self.expect(&Tok::Assign)?;
                let value = self.parse_expr()?;

                Stmt::Let {
                    name,
                    mutable,
                    ty,
                    value,
                }
            }
            Tok::Return => {
                self.check_jump("return", self.in_fn, "function")?;
                self.advance();
                if matches!(
                    self.peek(),
                    Tok::Newline | Tok::Semi | Tok::Dedent | Tok::Eof
                ) {
                    Stmt::Return(None)
                } else {
                    Stmt::Return(Some(self.parse_result()?))
                }
            }
            Tok::Break => {
                self.check_jump("break", self.in_loop, "loop")?;
                self.advance();
                Stmt::Break
            }
            Tok::Continue => {
                self.check_jump("continue", self.in_loop, "loop")?;
                self.advance();
                Stmt::Continue
            }
            Tok::Raise => {
                self.advance();
                let e = self.parse_expr()?;
                Stmt::Raise(e)
            }
            Tok::Ident(kw)
                if kw == "yield"
                    && !matches!(
                        self.toks.get(self.pos + 1).map(|t| &t.tok),
                        Some(
                            Tok::Assign
                                | Tok::PlusEq
                                | Tok::MinusEq
                                | Tok::StarEq
                                | Tok::SlashEq
                                | Tok::SlashSlashEq
                                | Tok::PercentEq
                                | Tok::StarStarEq
                                | Tok::AtEq
                                | Tok::AmpEq
                                | Tok::PipeEq
                                | Tok::CaretEq
                                | Tok::ShlEq
                                | Tok::ShrEq
                                | Tok::QuestionQuestionEq
                                | Tok::Dot
                        )
                    )
                    // `yield[0]` and `yield(x)` use a value of the program
                    // that has this name. Without one they yield.
                    && !(matches!(
                        self.toks.get(self.pos + 1).map(|t| &t.tok),
                        Some(Tok::LParen | Tok::LBracket)
                    ) && self.declares_name("yield")) =>
            {
                self.check_jump("yield", self.in_fn, "function")?;
                self.advance();
                if matches!(
                    self.peek(),
                    Tok::Newline | Tok::Semi | Tok::Dedent | Tok::Eof
                ) {
                    Stmt::Yield(None)
                } else {
                    Stmt::Yield(Some(self.parse_result()?))
                }
            }
            _ => {
                let start = self.pos;
                if let [first, second, ..] = &self.toks[start..] {
                    if first.tok == Tok::Minus && second.tok == Tok::Minus && first.col == second.start {
                        return Err(format!(
                            "{}: `--` is not an operator of Lumen; write `i -= 1`; a comment starts with `#`",
                            self.place(start)
                        ));
                    }
                }
                let e = self.parse_expr()?;
                let block_follows = self.toks[start..self.pos].iter().any(|t| t.tok == Tok::Newline);
                if matches!(e, Expr::Lambda { .. }) && block_follows && !self.in_fn {
                    return Err(format!(
                        "{}: this function has no name, so nothing can call it; write `fn f(x):`",
                        self.place(start)
                    ));
                }
                if self.check(&Tok::Comma) && self.assigns_on_this_line() {
                    self.assign_several(e, start)?
                } else {
                    self.parse_assignment(e, start)?
                }
            }
        };
        // Leaf statement must end the line; trailing tokens are an error.
        self.end_stmt()?;
        Ok(stmt)
    }

    /// The rest of a statement that starts with the expression `e`: a store
    /// into it, or nothing. `start` is its first token.
    pub(super) fn parse_assignment(&mut self, e: Expr, start: usize) -> PResult<Stmt> {
        let changes = |t: &Tok| *t == Tok::Assign || Self::compound_sign(t).is_some();
        if changes(self.peek()) {
            if let Some(problem) = not_a_place(&e) {
                return Err(format!("{}: {problem}", self.place(start)));
            }
        }
        Ok(if self.eat(&Tok::Assign) {
            let value = self.parse_expr()?;
            match e {
                Expr::Deref(inner) => Stmt::DerefAssign {
                    ptr: *inner,
                    value,
                },
                target => Stmt::Assign { target, value },
            }
        } else if let Some(op) = self.compound_op() {
            let rhs = self.parse_expr()?;
            fn bind_tmp(p: &mut Parser, expr: Expr) -> Expr {
                if matches!(
                    expr,
                    Expr::Ident(_)
                        | Expr::SelfExpr
                        | Expr::Int(_)
                        | Expr::Float(_)
                        | Expr::Str(_)
                        | Expr::Bool(_)
                        | Expr::Nil
                ) {
                    return expr;
                }
                let tmp = format!("{}{}", crate::compound::PARSER_TEMP, p.mtemp);
                p.mtemp += 1;
                p.mprelude.push(Stmt::Let {
                    name: tmp.clone(),
                    mutable: false,
                    ty: Type::Unknown,
                    value: expr,
                });
                Expr::Ident(tmp)
            }
            // Bind non-trivial subexpressions once while preserving syntactic
            // `Deref`/`Field`/`Index` chains so `cabi::resolve_access` keeps types.
            fn bind_place(p: &mut Parser, expr: Expr) -> Expr {
                match expr {
                    Expr::Deref(inner) => Expr::Deref(Box::new(bind_place(p, *inner))),
                    Expr::Field { obj, name } => Expr::Field {
                        obj: Box::new(bind_place(p, *obj)),
                        name,
                    },
                    Expr::Index { obj, index } => Expr::Index {
                        obj: Box::new(bind_place(p, *obj)),
                        index: Box::new(bind_tmp(p, *index)),
                    },
                    other => bind_tmp(p, other),
                }
            }
            use crate::compound::{marker, runs_code};
            if matches!(e, Expr::Index { .. } | Expr::Field { .. })
                && (runs_code(&rhs) || runs_code(&e))
            {
                self.mprelude.push(marker());
            }
            match e {
                Expr::Deref(inner) => {
                    let ptr = bind_place(self, *inner);
                    let read_expr = Expr::Deref(Box::new(ptr.clone()));
                    Stmt::DerefAssign {
                        ptr,
                        value: Expr::Binary {
                            op,
                            lhs: Box::new(read_expr),
                            rhs: Box::new(rhs),
                        },
                    }
                }
                Expr::Index { obj, index } => {
                    let o = bind_place(self, *obj);
                    let idx = bind_tmp(self, *index);
                    let target = Expr::Index {
                        obj: Box::new(o),
                        index: Box::new(idx),
                    };
                    let value = Expr::Binary {
                        op,
                        lhs: Box::new(target.clone()),
                        rhs: Box::new(rhs),
                    };
                    Stmt::Assign { target, value }
                }
                Expr::Field { obj, name } => {
                    let o = bind_place(self, *obj);
                    let target = Expr::Field {
                        obj: Box::new(o),
                        name,
                    };
                    let value = Expr::Binary {
                        op,
                        lhs: Box::new(target.clone()),
                        rhs: Box::new(rhs),
                    };
                    Stmt::Assign { target, value }
                }
                target => {
                    let value = Expr::Binary {
                        op,
                        lhs: Box::new(target.clone()),
                        rhs: Box::new(rhs),
                    };
                    Stmt::Assign { target, value }
                }
            }
        } else {
            Stmt::ExprStmt(e)
        })
    }

    pub(super) fn compound_op(&mut self) -> Option<BinOp> {
        let op = Self::compound_sign(self.peek())?;
        self.advance();
        Some(op)
    }

    /// The operator of `+=` and the like.
    fn compound_sign(sign: &Tok) -> Option<BinOp> {
        Some(match sign {
            Tok::PlusEq => BinOp::AddAssign,
            Tok::MinusEq => BinOp::Sub,
            Tok::StarEq => BinOp::Mul,
            Tok::SlashEq => BinOp::Div,
            Tok::SlashSlashEq => BinOp::FloorDiv,
            Tok::PercentEq => BinOp::Mod,
            Tok::AtEq => BinOp::MatMul,
            Tok::StarStarEq => BinOp::Pow,
            Tok::QuestionQuestionEq => BinOp::Coalesce,
            Tok::AmpEq => BinOp::BitAnd,
            Tok::PipeEq => BinOp::BitOr,
            Tok::CaretEq => BinOp::BitXor,
            Tok::ShlEq => BinOp::Shl,
            Tok::ShrEq => BinOp::Shr,
            _ => return None,
        })
    }

    pub(super) fn parse_enum_pat_head(&mut self) -> PResult<(Expr, Option<String>, String, Vec<String>)> {
        let first = self.ident()?;
        let is_mod_qual = !self.enums.contains_key(&first)
            && matches!(
                (
                    self.toks.get(self.pos).map(|t| &t.tok),
                    self.toks.get(self.pos + 2).map(|t| &t.tok),
                ),
                (Some(Tok::Dot), Some(Tok::Dot | Tok::LBracket))
            );
        let (mut target, local_en) = if is_mod_qual {
            self.expect(&Tok::Dot)?;
            let en2 = self.ident()?;
            (
                Expr::Field {
                    obj: Box::new(Expr::Ident(first)),
                    name: en2,
                },
                None,
            )
        } else {
            let le = if self.enums.contains_key(&first) {
                Some(first.clone())
            } else {
                None
            };
            (Expr::Ident(first), le)
        };
        if self.eat(&Tok::LBracket) {
            let mut type_args = Vec::new();
            if !self.check(&Tok::RBracket) {
                loop {
                    type_args.push(self.parse_type()?);
                    if !self.comma_continues(&Tok::RBracket) {
                        break;
                    }
                }
            }
            self.expect(&Tok::RBracket)?;
            target = Expr::TypeApp {
                callee: Box::new(target),
                type_args,
            };
        }
        self.expect(&Tok::Dot)?;
        let vn = self.ident()?;
        let local_vinfo = if let Some(ref en) = local_en {
            let einfo = self.enums.get(en).unwrap();
            let vinfo = einfo
                .variants
                .iter()
                .find(|v| v.name == vn)
                .ok_or_else(|| format!("{en} has no variant {vn}"))?
                .clone();
            Some((en.clone(), vinfo))
        } else {
            None
        };
        let mut bnames = Vec::new();
        if self.eat(&Tok::LParen) {
            if !self.check(&Tok::RParen) {
                loop {
                    bnames.push(self.ident()?);
                    if !self.comma_continues(&Tok::RParen) {
                        break;
                    }
                }
            }
            self.expect(&Tok::RParen)?;
            if let Some((ref en, ref vinfo)) = local_vinfo {
                if bnames.len() != vinfo.fields.len() {
                    return Err(format!(
                        "{en}.{vn} expects {} payload field(s), got {}",
                        vinfo.fields.len(),
                        bnames.len()
                    ));
                }
            }
        } else if let Some((ref en, ref vinfo)) = local_vinfo {
            if !vinfo.fields.is_empty() {
                return Err(format!(
                    "{en}.{vn} requires {} payload binding(s)",
                    vinfo.fields.len()
                ));
            }
        }
        Ok((target, local_en, vn, bnames))
    }

    pub(super) fn parse_if(&mut self) -> PResult<Stmt> {
        self.expect(&Tok::If)?;
        if self.eat(&Tok::Let) {
            let (target, _, vn, bnames) = self.parse_enum_pat_head()?;
            self.expect(&Tok::Assign)?;
            let rhs = self.parse_expr()?;
            self.expect(&Tok::Colon)?;
            let mut then = self.parse_simple_body()?;
            let tname = format!("#il{}", self.mtemp);
            self.mtemp += 1;
            let subref = Expr::Ident(tname.clone());
            for (idx, bn) in bnames.into_iter().enumerate().rev() {
                if bn != "_" {
                    then.insert(
                        0,
                        Stmt::Let {
                            name: bn,
                            mutable: false,
                            ty: Type::Unknown,
                            value: Expr::Field {
                                obj: Box::new(subref.clone()),
                                name: crate::typecheck::payload_field(idx),
                            },
                        },
                    );
                }
            }
            let cond = Expr::Call {
                callee: Box::new(Expr::Ident("#enum_is".into())),
                args: vec![subref, target, Expr::Str(std::sync::Arc::new(vn.into()))],
            };
            // One pattern does not claim to cover the enum, so there is an `else`
            // for the check of a `match`.
            self.skip_newlines();
            let els = Some(if self.eat(&Tok::Else) { self.parse_else()? } else { Vec::new() });
            self.mprelude.push(Stmt::Let {
                name: tname,
                mutable: false,
                ty: Type::Unknown,
                value: rhs,
            });
            return Ok(Stmt::If {
                cond,
                then,
                elifs: Vec::new(),
                els,
            });
        }
        let cond = self.parse_expr()?;
        self.expect(&Tok::Colon)?;
        let then = self.parse_simple_body()?;
        let mut elifs = Vec::new();
        let mut els = None;
        loop {
            self.skip_newlines();
            let line = self.line() as u32;
            if self.eat(&Tok::Elif) {
                let c = self.parse_expr()?;
                self.expect(&Tok::Colon)?;
                let mut b = self.parse_simple_body()?;
                b.insert(0, Stmt::SrcLine(line));
                elifs.push((c, b));
            } else if self.eat(&Tok::Else) {
                els = Some(self.parse_else()?);
                break;
            } else {
                break;
            }
        }
        Ok(Stmt::If {
            cond,
            then,
            elifs,
            els,
        })
    }

    /// What follows an `else`: a block, or another `if`, which is then the only
    /// statement of the block.
    fn parse_else(&mut self) -> PResult<Vec<Stmt>> {
        if !self.check(&Tok::If) {
            self.expect(&Tok::Colon)?;
            return self.parse_simple_body();
        }
        let line = self.line() as u32;
        let inner = self.parse_if()?;
        let mut block = vec![Stmt::SrcLine(line)];
        block.append(&mut self.mprelude);
        block.push(inner);
        Ok(block)
    }

    // `let a, b, c = expr`: bind RHS to a temp once, then bind each name to an
    // indexed element. The temp + all-but-last bindings go through mprelude (so
    // the enclosing block emits them first); the last binding is returned.
    pub(super) fn lower_destructure(
        &mut self,
        names: Vec<String>,
        value: Expr,
        mutable: bool,
    ) -> PResult<Stmt> {
        let t = format!("#d{}", self.mtemp);
        self.mtemp += 1;
        self.mprelude.push(Stmt::Let {
            name: t.clone(),
            mutable: false,
            ty: Type::Unknown,
            value,
        });
        let n = names.len();
        for (i, name) in names.into_iter().enumerate() {
            let bind = Stmt::Let {
                name,
                mutable,
                ty: Type::Unknown,
                value: Expr::Index {
                    obj: Box::new(Expr::Ident(t.clone())),
                    index: Box::new(Expr::Int(i as i64)),
                },
            };
            if i + 1 == n {
                return Ok(bind);
            }
            self.mprelude.push(bind);
        }
        unreachable!("destructure always has at least one name")
    }

    pub(super) fn peek_is_enum_pat(&self) -> bool {
        let mut idx = self.pos;
        let Some(Tok::Ident(first)) = self.toks.get(idx).map(|t| &t.tok) else {
            return false;
        };
        if self.enums.contains_key(first) {
            idx += 1;
            if matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::LBracket)) {
                let mut depth = 0usize;
                while idx < self.toks.len() {
                    match self.toks[idx].tok {
                        Tok::LBracket => depth += 1,
                        Tok::RBracket => {
                            depth -= 1;
                            if depth == 0 {
                                idx += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    idx += 1;
                }
                if depth != 0 {
                    return false;
                }
            }
            return matches!(
                (
                    self.toks.get(idx).map(|t| &t.tok),
                    self.toks.get(idx + 1).map(|t| &t.tok),
                ),
                (Some(Tok::Dot), Some(Tok::Ident(_)))
            );
        }
        // External/imported enum pattern: `[mod.]Enum[T...].Variant[(b0, ...)] (: | if | ,)`
        if matches!(
            (
                self.toks.get(idx + 1).map(|t| &t.tok),
                self.toks.get(idx + 2).map(|t| &t.tok),
            ),
            (Some(Tok::Dot), Some(Tok::Ident(_)))
        ) && matches!(
            self.toks.get(idx + 3).map(|t| &t.tok),
            Some(Tok::Dot | Tok::LBracket)
        ) {
            idx += 2;
        }
        let Some(Tok::Ident(en)) = self.toks.get(idx).map(|t| &t.tok) else {
            return false;
        };
        if !en.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            return false;
        }
        idx += 1;
        if matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::LBracket)) {
            let mut depth = 0usize;
            while idx < self.toks.len() {
                match self.toks[idx].tok {
                    Tok::LBracket => depth += 1,
                    Tok::RBracket => {
                        depth -= 1;
                        if depth == 0 {
                            idx += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                idx += 1;
            }
            if depth != 0 {
                return false;
            }
        }
        let (Some(Tok::Dot), Some(Tok::Ident(vn))) = (
            self.toks.get(idx).map(|t| &t.tok),
            self.toks.get(idx + 1).map(|t| &t.tok),
        ) else {
            return false;
        };
        if !vn.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            return false;
        }
        idx += 2;
        if matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::LParen)) {
            idx += 1;
            if !matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::RParen)) {
                loop {
                    if !matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::Ident(_))) {
                        return false;
                    }
                    idx += 1;
                    if matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::Comma)) {
                        idx += 1;
                        if matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::RParen)) {
                            break;
                        }
                    } else {
                        break;
                    }
                }
            }
            if !matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::RParen)) {
                return false;
            }
            idx += 1;
        }
        matches!(
            self.toks.get(idx).map(|t| &t.tok),
            Some(Tok::Colon | Tok::If | Tok::Comma | Tok::Pipe)
        )
    }

    /// The values of `case 1 | 2`: either of them matches.
    fn parse_alternatives(&mut self, out: &mut Vec<Expr>) -> PResult<()> {
        fn split(e: Expr, out: &mut Vec<Expr>) {
            match e {
                Expr::Binary {
                    op: BinOp::BitOr,
                    lhs,
                    rhs,
                } => {
                    split(*lhs, out);
                    split(*rhs, out);
                }
                e => out.push(e),
            }
        }
        let at = self.place(self.pos);
        let first = out.len();
        split(self.parse_bp(0)?, out);
        for value in &out[first..] {
            match value {
                Expr::Ident(name) if name == "_" => {
                    return Err(format!("{at}: `_` matches every value, so it stands alone: `case _:`"));
                }
                Expr::Range { .. } => {
                    return Err(format!(
                        "{at}: `case` compares with single values; for a range write `case n if n in 1..5:`"
                    ));
                }
                _ => {}
            }
        }
        Ok(())
    }

    // match SUBJ: / case PAT [| PAT...] / case PAT [, PAT...] [if GUARD]: BODY / case _ : BODY
    // Lowered entirely to a Stmt::If chain here, so no backend sees `match`
    // (3-way byte-identical is automatic). See plan/match-design.md.
    pub(super) fn parse_match(&mut self) -> PResult<Stmt> {
        self.expect(&Tok::Match)?;
        let subj = self.parse_expr()?;
        self.expect(&Tok::Colon)?;
        self.open_block()?;

        // Bind SUBJ to a fresh temp unless it is already trivial to re-read.
        // The binding is held locally and pushed to mprelude only at the very
        // end: case bodies call parse_body, which drains mprelude, so pushing
        // early would let the first case steal our SUBJ `let`.
        let trivial = matches!(
            subj,
            Expr::Ident(_)
                | Expr::Int(_)
                | Expr::Str(_)
                | Expr::Bool(_)
                | Expr::Nil
                | Expr::SelfExpr
        );
        let mut subj_let: Option<Stmt> = None;
        let subref: Expr = if trivial {
            subj.clone()
        } else {
            let t = format!("#m{}", self.mtemp);
            self.mtemp += 1;
            subj_let = Some(Stmt::Let {
                name: t.clone(),
                mutable: false,
                ty: Type::Unknown,
                value: subj,
            });
            Expr::Ident(t)
        };

        // Keep binding and guard metadata until lowering. A guarded binding needs
        // a small nested fallback chain so its binding executes before its guard.
        let mut arms: Vec<MatchArm> = Vec::new();
        let mut seen_default = false;
        let mut matched_enum: Option<String> = None;
        let mut mixed_match = false;
        let mut covered_variants: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        loop {
            self.skip_newlines();
            if self.check(&Tok::Dedent) || self.check(&Tok::Eof) {
                break;
            }
            let line = self.line() as u32;
            if !self.check(&Tok::Case) {
                return Err(format!(
                    "{}: expected `case`, found {}; each branch of a `match` starts with it, as in `case 1:`",
                    self.place(self.pos),
                    self.peek()
                ));
            }
            if seen_default {
                return Err(format!(
                    "{}: a case after `_`/binding is unreachable; a name matches every value, so move this case up",
                    self.place(self.pos)
                ));
            }
            self.advance();

            // Check whether this case starts with an enum variant pattern (`Enum.Variant...`
            // or `[mod.]Enum[T...].Variant[(...)]`).
            let is_enum_pat = self.peek_is_enum_pat();
            if is_enum_pat {
                let mut conds: Vec<Expr> = Vec::new();
                let mut destructure: Vec<(String, Expr)> = Vec::new();
                let mut payload_values: Vec<Expr> = Vec::new();
                let mut arm_variants: Vec<(String, String)> = Vec::new();
                let mut multi = false;
                loop {
                    let first = self.ident()?;
                    let is_mod_qual = !self.enums.contains_key(&first)
                        && matches!(
                            (
                                self.toks.get(self.pos).map(|t| &t.tok),
                                self.toks.get(self.pos + 2).map(|t| &t.tok),
                            ),
                            (Some(Tok::Dot), Some(Tok::Dot | Tok::LBracket))
                        );
                    let (mut target, local_en) = if is_mod_qual {
                        self.expect(&Tok::Dot)?;
                        let en2 = self.ident()?;
                        (
                            Expr::Field {
                                obj: Box::new(Expr::Ident(first)),
                                name: en2,
                            },
                            None,
                        )
                    } else {
                        let le = if self.enums.contains_key(&first) {
                            Some(first.clone())
                        } else {
                            None
                        };
                        (Expr::Ident(first), le)
                    };
                    if self.eat(&Tok::LBracket) {
                        let mut type_args = Vec::new();
                        if !self.check(&Tok::RBracket) {
                            loop {
                                type_args.push(self.parse_type()?);
                                if !self.comma_continues(&Tok::RBracket) {
                                    break;
                                }
                            }
                        }
                        self.expect(&Tok::RBracket)?;
                        target = Expr::TypeApp {
                            callee: Box::new(target),
                            type_args,
                        };
                    }
                    self.expect(&Tok::Dot)?;
                    let vn = self.ident()?;
                    let local_vinfo = if let Some(ref en) = local_en {
                        let einfo = self.enums.get(en).unwrap();
                        let vinfo = einfo
                            .variants
                            .iter()
                            .find(|v| v.name == vn)
                            .ok_or_else(|| format!("{en} has no variant {vn}"))?
                            .clone();
                        Some((en.clone(), vinfo))
                    } else {
                        None
                    };
                    if self.eat(&Tok::LParen) {
                        if multi {
                            return Err(
                                "cannot destructure enum payload in a pattern with alternatives"
                                    .into(),
                            );
                        }
                        let mut bnames = Vec::new();
                        if !self.check(&Tok::RParen) {
                            loop {
                                let name = if self.at_payload_value() {
                                    let name = format!("__lm_payload{}", bnames.len());
                                    let mut values = Vec::new();
                                    self.parse_alternatives(&mut values)?;
                                    payload_values.push(eq_chain(&Expr::Ident(name.clone()), &values));
                                    name
                                } else {
                                    self.ident()?
                                };
                                bnames.push(name);
                                if !self.comma_continues(&Tok::RParen) {
                                    break;
                                }
                            }
                        }
                        self.expect(&Tok::RParen)?;
                        if let Some((ref en, ref vinfo)) = local_vinfo {
                            if bnames.len() != vinfo.fields.len() {
                                return Err(format!(
                                    "{en}.{vn} expects {} payload field(s), got {}",
                                    vinfo.fields.len(),
                                    bnames.len()
                                ));
                            }
                        }
                        for (idx, bn) in bnames.into_iter().enumerate() {
                            if bn != "_" {
                                destructure.push((
                                    bn,
                                    Expr::Field {
                                        obj: Box::new(subref.clone()),
                                        name: crate::typecheck::payload_field(idx),
                                    },
                                ));
                            }
                        }
                    } else if let Some((ref en, ref vinfo)) = local_vinfo {
                        if !vinfo.fields.is_empty() {
                            return Err(format!(
                                "{en}.{vn} requires {} payload binding(s)",
                                vinfo.fields.len()
                            ));
                        }
                    }
                    conds.push(Expr::Call {
                        callee: Box::new(Expr::Ident("#enum_is".into())),
                        args: vec![
                            subref.clone(),
                            target,
                            Expr::Str(std::sync::Arc::new(vn.clone().into())),
                        ],
                    });
                    if let Some(en) = local_en {
                        arm_variants.push((en, vn));
                    } else {
                        mixed_match = true;
                    }
                    if self.eat(&Tok::Comma) || self.eat(&Tok::Pipe) {
                        if !destructure.is_empty() {
                            return Err(
                                "cannot combine payload destructuring with alternatives"
                                    .into(),
                            );
                        }
                        multi = true;
                        continue;
                    }
                    break;
                }
                let mut guard = if self.eat(&Tok::If) {
                    Some(self.parse_bp(0)?)
                } else {
                    None
                };
                for value in payload_values.into_iter().rev() {
                    guard = Some(match guard {
                        None => value,
                        Some(rest) => {
                            Expr::Binary { op: BinOp::And, lhs: Box::new(value), rhs: Box::new(rest) }
                        }
                    });
                }
                if guard.is_none() {
                    for (en, vn) in arm_variants {
                        match &matched_enum {
                            None => {
                                matched_enum = Some(en);
                                covered_variants.insert(vn);
                            }
                            Some(prev) if prev == &en => {
                                covered_variants.insert(vn);
                            }
                            Some(_) => mixed_match = true,
                        }
                    }
                }
                self.expect(&Tok::Colon)?;
                let mut body = self.parse_body()?;
                let mut combined = conds.remove(0);
                for extra in conds {
                    combined = Expr::Binary {
                        op: BinOp::Or,
                        lhs: Box::new(combined),
                        rhs: Box::new(extra),
                    };
                }
                if guard.is_none() && !destructure.is_empty() {
                    for (bn, val) in destructure.drain(..).rev() {
                        body.insert(
                            0,
                            Stmt::Let {
                                name: bn,
                                mutable: false,
                                ty: Type::Unknown,
                                value: val,
                            },
                        );
                    }
                }
                arms.push(MatchArm {
                    line,
                    guarded: false,
                    cond: Some(combined),
                    binding: None,
                    destructure,
                    guard,
                    body,
                });
                continue;
            }

            // First pattern: a binding/wildcard ident, or a value to compare.
            let mut bind: Option<String> = None;
            let mut alts: Vec<Expr> = Vec::new();
            if let Tok::Ident(name) = self.peek().clone() {
                // bare ident, NOT followed by a member/call/index, is a binding
                let is_binding = self.pos + 1 < self.toks.len()
                    && matches!(
                        &self.toks[self.pos + 1].tok,
                        Tok::Colon | Tok::If | Tok::Comma
                    )
                    && !self.is_constant(&name);
                if is_binding {
                    bind = Some(name);
                    self.advance();
                } else {
                    self.parse_alternatives(&mut alts)?;
                }
            } else {
                self.parse_alternatives(&mut alts)?;
            }
            // or-pattern: more comma-separated values (only for value patterns)
            while bind.is_none() && self.eat(&Tok::Comma) {
                self.parse_alternatives(&mut alts)?;
            }
            if bind.is_none() {
                mixed_match = true;
            }
            // optional guard
            let mut guard = if self.eat(&Tok::If) {
                Some(self.parse_bp(0)?)
            } else {
                None
            };
            self.expect(&Tok::Colon)?;
            let mut body = self.parse_body()?;

            // Build this arm's condition.
            let is_wild = bind.as_deref() == Some("_");
            if let Some(name) = &bind {
                // Binding/wildcard without a guard is an irrefutable default. A
                // guarded binding remains refutable and is lowered separately.
                let binding = if is_wild { None } else { Some(name.clone()) };
                if binding.is_none() {
                    if guard.is_none() {
                        seen_default = true;
                    }
                    arms.push(MatchArm {
                    line,
                        guarded: guard.is_some(),
                        cond: guard.take(),
                        binding,
                        destructure: Vec::new(),
                        guard: None,
                        body,
                    });
                } else {
                    if guard.is_none() {
                        if let Some(name) = &binding {
                            body.insert(
                                0,
                                Stmt::Let {
                                    name: name.clone(),
                                    mutable: false,
                                    ty: Type::Unknown,
                                    value: subref.clone(),
                                },
                            );
                        }
                        seen_default = true;
                    }
                    arms.push(MatchArm {
                    line,
                        guarded: false,
                        cond: None,
                        binding,
                        destructure: Vec::new(),
                        guard,
                        body,
                    });
                }
            } else {
                // Value pattern(s): SUBJ == a [or SUBJ == b ...]. A value guard
                // can remain part of the condition because it needs no binding.
                let mut cond = eq_chain(&subref, &alts);
                let guarded = guard.is_some() || alts.iter().any(|a| matches!(a, Expr::Ident(_)));
                if let Some(g) = guard {
                    cond = Expr::Binary {
                        op: BinOp::And,
                        lhs: Box::new(cond),
                        rhs: Box::new(g),
                    };
                }
                arms.push(MatchArm {
                    line,
                    guarded,
                    cond: Some(cond),
                    binding: None,
                    destructure: Vec::new(),
                    guard: None,
                    body,
                });
            }
        }
        self.expect(&Tok::Dedent)?;

        if !seen_default && !mixed_match {
            if let Some(ename) = &matched_enum {
                if let Some(einfo) = self.enums.get(ename) {
                    let missing: Vec<&str> = einfo
                        .variants
                        .iter()
                        .filter(|v| !covered_variants.contains(&v.name))
                        .map(|v| v.name.as_str())
                        .collect();
                    if !missing.is_empty() {
                        return Err(format!(
                            "non-exhaustive match on enum {ename}: missing variant(s) {}",
                            missing.join(", ")
                        ));
                    }
                }
            }
        }

        let first_line = arms.first().filter(|arm| arm.guarded).map(|arm| Stmt::SrcLine(arm.line));
        let has_binding_guard = arms
            .iter()
            .any(|arm| arm.guard.is_some() && (arm.binding.is_some() || !arm.destructure.is_empty()));
        let stmt = if has_binding_guard {
            // Existing matches keep their compact if/elif/else shape. Only the
            // binding-guard form needs nested ifs to bind before evaluating guard.
            let chain = lower_match_chain(&arms, 0, &subref);
            Stmt::If {
                cond: Expr::Bool(true),
                then: chain,
                elifs: Vec::new(),
                els: None,
            }
        } else {
            // Fold arms into an If chain. Leading guarded/value arms -> cond/elifs,
            // a trailing default (cond=None) -> els.
            let mut els: Option<Vec<Stmt>> = None;
            if matches!(
                arms.last(),
                Some(MatchArm {
                    cond: None,
                    guard: None,
                    ..
                })
            ) {
                els = Some(arms.pop().unwrap().body);
            }
            if arms.is_empty() {
                // only a default (or nothing): run it unconditionally (or no-op)
                Stmt::If {
                    cond: Expr::Bool(true),
                    then: els.unwrap_or_default(),
                    elifs: Vec::new(),
                    els: None,
                }
            } else {
                let first = arms.remove(0);
                let elifs: Vec<(Expr, Vec<Stmt>)> = arms
                    .into_iter()
                    .map(|mut arm| {
                        arm.body.insert(0, Stmt::SrcLine(arm.line));
                        (arm.cond.expect("non-default match arm"), arm.body)
                    })
                    .collect();
                Stmt::If {
                    cond: first.cond.expect("non-default match arm"),
                    then: first.body,
                    elifs,
                    els,
                }
            }
        };
        // Now that all case bodies are parsed (and have drained their own
        // preludes), publish the SUBJ binding so the enclosing block emits it
        // right before this lowered `if`.
        if let Some(sl) = subj_let {
            self.mprelude.push(sl);
        }
        // An error in a guard or constant of the first `case` names its line. Another
        // error there is about the value that `match` looks at.
        self.mprelude.extend(first_line);
        Ok(stmt)
    }
}
