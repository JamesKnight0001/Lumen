//! Expressions and calls.

use super::*;

impl Parser {
    pub(super) fn parse_expr(&mut self) -> PResult<Expr> {
        let value = self.parse_bp(0)?;

        if self.eat(&Tok::If) {
            let cond = self.parse_bp(0)?;
            self.expect(&Tok::Else)?;
            let els = self.parse_expr()?;
            return Ok(Expr::IfElse {
                cond: Box::new(cond),
                then: Box::new(value),
                els: Box::new(els),
            });
        }
        Ok(value)
    }

    pub(super) fn prefix_bp(op: &Tok) -> Option<u8> {
        match op {
            Tok::Not => Some(8),
            Tok::Minus => Some(27),
            Tok::Tilde => Some(27),
            Tok::Star | Tok::StarStar | Tok::Amp => Some(29),
            _ => None,
        }
    }

    // Binding powers for infix operators as (left_bp, right_bp). Higher binds
    // tighter; left < right means left-associative. StarStar uses (28, 27) so it
    // is right-associative (2 ** 3 ** 2 groups as 2 ** (3 ** 2)).
    pub(super) fn infix_bp(op: &Tok) -> Option<(u8, u8)> {
        Some(match op {
            Tok::PipeGt => (1, 2),
            Tok::QuestionQuestion => (3, 4),
            Tok::Or => (5, 6),
            Tok::And => (7, 8),
            Tok::EqEq | Tok::NotEq => (9, 10),
            Tok::Lt | Tok::LtEq | Tok::Gt | Tok::GtEq => (11, 12),

            Tok::In => (11, 12),
            Tok::Not => (11, 12),
            Tok::DotDot | Tok::DotDotEq => (13, 14),
            Tok::Pipe => (15, 16),
            Tok::Caret => (17, 18),
            Tok::Amp => (19, 20),
            Tok::Shl | Tok::Shr => (21, 22),
            Tok::Plus | Tok::Minus => (23, 24),
            Tok::Star | Tok::Slash | Tok::SlashSlash | Tok::Percent | Tok::At => (25, 26),

            Tok::StarStar => (28, 27),
            Tok::As => (28, 29),
            _ => return None,
        })
    }

    pub(super) fn parse_bp(&mut self, min_bp: u8) -> PResult<Expr> {
        // Every recursive expression path (prefix, infix rhs, grouped primaries)
        // funnels through here, so one guard bounds the whole descent.
        if self.depth >= PARSE_DEPTH_LIMIT {
            return Err(format!("{}: expression too deeply nested", self.place(self.pos)));
        }
        self.depth += 1;
        let r = self.parse_bp_inner(min_bp);
        self.depth -= 1;
        r
    }

    pub(super) fn parse_bp_inner(&mut self, min_bp: u8) -> PResult<Expr> {
        let is_await = matches!(self.peek(), Tok::Ident(s) if s == "await")
            && matches!(
                self.toks.get(self.pos + 1).map(|t| &t.tok),
                Some(
                    Tok::Ident(_)
                        | Tok::Int(_)
                        | Tok::Float(_)
                        | Tok::Str(_)
                        | Tok::FStr(_)
                        | Tok::ByteStr(_)
                        | Tok::Utf16Str(_)
                        | Tok::True
                        | Tok::False
                        | Tok::Nil
                        | Tok::SelfKw
                        | Tok::LParen
                        | Tok::LBracket
                        | Tok::LBrace
                )
            );
        let mut lhs = if is_await {
            self.advance();
            let rhs = self.parse_bp(27)?;
            Expr::Await(Box::new(rhs))
        } else if let Some(bp) = Self::prefix_bp(self.peek()) {
            let op = self.advance();
            if matches!(op, Tok::Star | Tok::Amp) && matches!(self.peek(), Tok::Int(_) | Tok::Float(_) | Tok::Str(_)) {
                return Err(format!(
                    "{}: expected an expression, found {op}; a value is missing before it",
                    self.place(self.pos - 1)
                ));
            }
            let rhs = self.parse_bp(bp)?;
            match op {
                // Its number without the sign is one more than the largest `int`.
                Tok::Minus if matches!(rhs, Expr::Int(i64::MIN)) => rhs,
                Tok::Minus => Expr::Unary {
                    op: UnOp::Neg,
                    expr: Box::new(rhs),
                },
                Tok::Not => Expr::Unary {
                    op: UnOp::Not,
                    expr: Box::new(rhs),
                },
                Tok::Tilde => Expr::Unary {
                    op: UnOp::BitNot,
                    expr: Box::new(rhs),
                },
                Tok::Star => Expr::Deref(Box::new(rhs)),
                Tok::StarStar => Expr::Deref(Box::new(Expr::Deref(Box::new(rhs)))),
                Tok::Amp => Expr::AddrOf(Box::new(rhs)),
                _ => unreachable!(),
            }
        } else {
            self.parse_postfix()?
        };

        loop {
            let op = self.peek().clone();
            let Some((lbp, rbp)) = Self::infix_bp(&op) else {
                break;
            };
            if lbp < min_bp {
                break;
            }
            let at = self.pos;
            self.advance();
            // `a && b` would be `a & (&b)`.
            let (first, second) = (&self.toks[self.pos - 1], &self.toks[self.pos]);
            if op == Tok::Amp && second.tok == Tok::Amp && first.line == second.line && first.col == second.start {
                return Err(format!("{}: expected an expression, found `&`", self.place(self.pos)));
            }
            if matches!(op, Tok::As) {
                let ty = self.parse_type()?;
                lhs = Expr::Cast {
                    expr: Box::new(lhs),
                    ty,
                };
                continue;
            }
            if matches!(op, Tok::DotDot | Tok::DotDotEq) {
                if self.check(&Tok::RBracket) {
                    return Err(format!(
                        "{}: a range needs an end; a slice that runs to the end is written with `:`, as in `xs[1:]`",
                        self.place(self.pos)
                    ));
                }
                let rhs = self.parse_bp(rbp)?;
                let hi = if matches!(op, Tok::DotDotEq) {
                    Expr::Binary {
                        op: BinOp::Add,
                        lhs: Box::new(rhs),
                        rhs: Box::new(Expr::Int(1)),
                    }
                } else {
                    rhs
                };
                lhs = Expr::Range {
                    lo: Box::new(lhs),
                    hi: Box::new(hi),
                };
                continue;
            }

            if matches!(op, Tok::Not) {
                self.expect(&Tok::In)?;
            }
            if matches!(op, Tok::PipeGt) {
                let start = self.pos;
                let rhs = self.parse_bp(rbp)?;
                self.check_pipe_target(start, &rhs)?;
                lhs = Self::lower_pipe(lhs, rhs);
                continue;
            }
            let rhs = self.parse_bp(rbp)?;
            if short_forms::compares(&op) {
                lhs = self.comparison_from(lhs, &op, at, rhs)?;
                continue;
            }
            let bop = match op {
                Tok::QuestionQuestion => BinOp::Coalesce,
                Tok::Plus => BinOp::Add,
                Tok::Minus => BinOp::Sub,
                Tok::Star => BinOp::Mul,
                Tok::At => BinOp::MatMul,
                Tok::StarStar => BinOp::Pow,
                Tok::Slash => BinOp::Div,
                Tok::SlashSlash => BinOp::FloorDiv,
                Tok::Percent => BinOp::Mod,
                Tok::Pipe => BinOp::BitOr,
                Tok::Caret => BinOp::BitXor,
                Tok::Amp => BinOp::BitAnd,
                Tok::Shl => BinOp::Shl,
                Tok::Shr => BinOp::Shr,
                Tok::And => BinOp::And,
                Tok::Or => BinOp::Or,
                _ => unreachable!(),
            };
            lhs = Expr::Binary {
                op: bop,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    /// `x |> f + 1` would call the sum, since the other operators bind tighter.
    fn check_pipe_target(&self, start: usize, target: &Expr) -> PResult<()> {
        let what = match target {
            Expr::Binary { .. } => "an operator goes on behind it; put the pipe in parentheses, as in `(x |> f) + 1`",
            Expr::Ident(name) if name == "_" => "`_` alone is none; write the call that takes the value, as in `x |> f(1, _)`",
            Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil | Expr::List(_) | Expr::Map(_) => {
                "this value is none"
            }
            Expr::Call { args, .. } | Expr::Method { args, .. } => {
                if args.iter().filter(|a| matches!(a, Expr::Ident(s) if s == "_")).count() < 2 {
                    return Ok(());
                }
                "`_` stands for the value once; bind the value with `let` to use it twice"
            }
            _ => return Ok(()),
        };
        Err(format!("{}: `|>` needs a function or a call on its right side, and {what}", self.place(start)))
    }

    pub(super) fn lower_pipe(lhs: Expr, rhs: Expr) -> Expr {
        fn place(args: &mut Vec<Expr>, lhs: Expr) {
            let slot = args
                .iter_mut()
                .map(|a| match crate::call_args::named_value(a) {
                    Some(_) => crate::call_args::named_value(a).expect("a named argument"),
                    None => a,
                })
                .find(|a| matches!(a, Expr::Ident(s) if s == "_"));
            match slot {
                Some(slot) => *slot = lhs,
                None => args.insert(0, lhs),
            }
        }
        match rhs {
            Expr::Call { callee, mut args } => {
                place(&mut args, lhs);
                Expr::Call { callee, args }
            }
            Expr::Method {
                obj,
                name,
                mut args,
            } => {
                place(&mut args, lhs);
                Expr::Method { obj, name, args }
            }
            Expr::Field { obj, name } => Expr::Method {
                obj,
                name,
                args: vec![lhs],
            },
            other => Expr::Call {
                callee: Box::new(other),
                args: vec![lhs],
            },
        }
    }

    /// The arguments of a call after its `(`, and the `)`.
    fn parse_call_args(&mut self) -> PResult<Vec<Expr>> {
        let open = self.toks[self.pos - 1].line as u32;
        let mut args = Vec::new();
        let mut has_names = false;
        while !self.check(&Tok::RParen) {
            let at = self.pos;
            match self.toks.get(at + 1).map(|t| &t.tok) {
                Some(Tok::Assign) => {
                    args.push(self.parse_named_arg()?);
                    has_names = true;
                }
                Some(Tok::Colon) if self.check_ident() => {
                    return Err(format!(
                        "{}: after an argument without a name, a name is followed by `=`: write `{}=…`",
                        self.place(at + 1),
                        self.ident()?
                    ));
                }
                _ if has_names => {
                    return Err(format!(
                        "{}: an argument without a name cannot follow one with a name; put it before them, or name it too",
                        self.place(at)
                    ));
                }
                _ => {
                    let value = self.parse_expr()?;
                    if self.check(&Tok::For) {
                        return self.parse_comprehension_arg(value, open, args.is_empty());
                    }
                    args.push(value);
                }
            }
            if self.check(&Tok::Assign) {
                return Err(format!(
                    "{}: only a name can stand before `=` in a call; write `==` to compare",
                    self.place(self.pos)
                ));
            }
            if !self.comma_continues(&Tok::RParen) {
                break;
            }
        }
        self.expect(&Tok::RParen)?;
        Ok(args)
    }

    /// `name=value` in a call.
    fn parse_named_arg(&mut self) -> PResult<Expr> {
        let place = self.place(self.pos);
        let name = match self.advance() {
            Tok::Ident(name) => name,
            other => match crate::lexer::keyword_spelling(&other) {
                Some(word) => word.to_string(),
                None => return Err(format!("{place}: only a name can stand before `=` in a call; write `==` to compare")),
            },
        };
        self.expect(&Tok::Assign)?;
        Ok(crate::call_args::named(&place, name, self.parse_expr()?))
    }

    /// `sum(x * x for x in xs)`: a comprehension that is the only argument
    /// needs no brackets.
    fn parse_comprehension_arg(&mut self, elem: Expr, line: u32, alone: bool) -> PResult<Vec<Expr>> {
        let place = self.place(self.pos);
        self.advance();
        let list = self.list_comprehension(elem, line)?;
        if !alone || !self.check(&Tok::RParen) {
            return Err(format!(
                "{place}: a comprehension beside other arguments needs brackets, as in `f([x for x in xs], y)`"
            ));
        }
        self.advance();
        Ok(vec![list])
    }

    pub(super) fn parse_postfix(&mut self) -> PResult<Expr> {
        let mut e = self.parse_primary()?;
        loop {
            match self.peek() {
                Tok::LParen => {
                    self.advance();
                    if self.is_nargs() {
                        let args = self.parse_nargs()?;
                        e = Expr::NamedCall {
                            callee: Box::new(e),
                            args,
                        };
                    } else {
                        let args = self.parse_call_args()?;
                        e = Expr::Call {
                            callee: Box::new(e),
                            args,
                        };
                    }
                }
                Tok::Dot => {
                    self.advance();
                    let name = self.member_ident()?;
                    if self.check(&Tok::LParen) {
                        self.advance();
                        let args = self.parse_call_args()?;
                        e = Expr::Method {
                            obj: Box::new(e),
                            name,
                            args,
                        };
                    } else {
                        e = Expr::Field {
                            obj: Box::new(e),
                            name,
                        };
                    }
                }
                Tok::QuestionDot => {
                    self.advance();
                    let name = self.member_ident()?;
                    if self.check(&Tok::LParen) {
                        self.advance();
                        let mut margs = vec![e, Expr::Str(std::sync::Arc::new(name.into()))];
                        margs.append(&mut self.parse_call_args()?);
                        e = Expr::Call {
                            callee: Box::new(Expr::Ident("#opt_method".into())),
                            args: margs,
                        };
                    } else {
                        e = Expr::Call {
                            callee: Box::new(Expr::Ident("#opt_field".into())),
                            args: vec![e, Expr::Str(std::sync::Arc::new(name.into()))],
                        };
                    }
                }
                Tok::LBracket => {
                    self.advance();

                    if matches!(self.peek(), Tok::DotDot | Tok::DotDotEq) {
                        return Err(format!(
                            "{}: a range needs a start; a slice from the beginning is written with `:`, as in `xs[:2]`",
                            self.place(self.pos)
                        ));
                    }

                    if self.check(&Tok::Colon) {
                        e = self.parse_slice(e, None)?;
                    } else {
                        let first = self.parse_expr()?;
                        if self.check(&Tok::Colon) {
                            e = self.parse_slice(e, Some(first))?;
                        } else if self.eat(&Tok::Comma) {
                            let mut type_args = vec![expr_to_type_syntax(&first)?];
                            if !self.check(&Tok::RBracket) {
                                loop {
                                    let arg_expr = self.parse_expr()?;
                                    type_args.push(expr_to_type_syntax(&arg_expr)?);
                                    if !self.comma_continues(&Tok::RBracket) {
                                        break;
                                    }
                                }
                            }
                            self.expect(&Tok::RBracket)?;
                            e = Expr::TypeApp {
                                callee: Box::new(e),
                                type_args,
                            };
                        } else {
                            self.expect(&Tok::RBracket)?;
                            e = Expr::Index {
                                obj: Box::new(e),
                                index: Box::new(first),
                            };
                        }
                    }
                }
                _ => break,
            }
        }
        Ok(e)
    }

    // Distinguish `f(x: 1)` (named/struct-literal args) from a positional call by
    // peeking for `Ident :` right after the open paren.
    pub(super) fn is_nargs(&self) -> bool {
        self.pos + 1 < self.toks.len()
            && matches!(&self.toks[self.pos].tok, Tok::Ident(_))
            && matches!(&self.toks[self.pos + 1].tok, Tok::Colon)
    }

    pub(super) fn parse_nargs(&mut self) -> PResult<Vec<(String, Expr)>> {
        let mut args = Vec::new();
        if !self.check(&Tok::RParen) {
            loop {
                let name = self.ident()?;
                if !self.eat(&Tok::Assign) {
                    self.expect(&Tok::Colon)?;
                }
                let val = self.parse_expr()?;
                args.push((name, val));
                if !self.comma_continues(&Tok::RParen) {
                    break;
                }
            }
        }
        self.expect(&Tok::RParen)?;
        Ok(args)
    }

    /// The number at `at`. Its suffix says the type that low-level code computes
    /// with; other code knows only `int` and `float`.
    fn with_suffix(&self, at: usize, number: Expr) -> Expr {
        match self.toks[at].suffix {
            Some(ty) if self.low_level => Expr::Cast { expr: Box::new(number), ty: Type::Named(ty.into()) },
            _ => number,
        }
    }

    pub(super) fn parse_primary(&mut self) -> PResult<Expr> {
        let at = self.pos;
        match self.advance() {
            Tok::Int(n) => Ok(self.with_suffix(at, Expr::Int(n))),
            Tok::Float(f) => Ok(self.with_suffix(at, Expr::Float(f))),
            Tok::Str(s) => Ok(Expr::Str(std::sync::Arc::new(crate::raw_bytes::value(&s)))),
            Tok::ByteStr(b) => Ok(Expr::ByteStr(b)),
            Tok::Utf16Str(u) => Ok(Expr::Utf16Str(u)),
            Tok::FStr(s) => Ok(Expr::FStr(parse_fstring(&s, self.toks[at].line, &self.toks[at].holes)?)),
            Tok::True => Ok(Expr::Bool(true)),
            Tok::False => Ok(Expr::Bool(false)),
            Tok::Nil => Ok(Expr::Nil),
            Tok::SelfKw => Ok(Expr::SelfExpr),
            Tok::Ident(s) if s == "zeroed" && self.check(&Tok::LParen) => {
                self.advance();
                self.expect(&Tok::RParen)?;
                Ok(Expr::Zeroed)
            }
            Tok::Ident(s) if s == "asm" && self.check(&Tok::LParen) => {
                self.advance();
                let template = match self.advance() {
                    Tok::Str(t) => t,
                    other => {
                        return Err(format!(
                            "{}: asm() expects template string first, found {}",
                            self.place(self.pos),
                            other
                        ))
                    }
                };
                self.expect(&Tok::Comma)?;
                let constraints = match self.advance() {
                    Tok::Str(c) => c,
                    other => {
                        return Err(format!(
                            "{}: asm() expects constraint string second, found {}",
                            self.place(self.pos),
                            other
                        ))
                    }
                };
                let mut inputs = Vec::new();
                while self.eat(&Tok::Comma) {
                    if self.check(&Tok::RParen) {
                        break;
                    }
                    inputs.push(self.parse_expr()?);
                }
                self.expect(&Tok::RParen)?;
                let has_output = constraints.trim_start().starts_with('=');
                Ok(Expr::InlineAsm {
                    template,
                    constraints,
                    inputs,
                    has_output,
                })
            }
            Tok::Ident(s) if s == "sizeof" && self.check(&Tok::LParen) => {
                self.advance();
                let ty = self.parse_type()?;
                self.expect(&Tok::RParen)?;
                Ok(Expr::SizeOf(ty))
            }
            Tok::Ident(s) if s == "alignof" && self.check(&Tok::LParen) => {
                self.advance();
                let ty = self.parse_type()?;
                self.expect(&Tok::RParen)?;
                Ok(Expr::AlignOf(ty))
            }
            Tok::Ident(s) if s == "offsetof" && self.check(&Tok::LParen) => {
                self.advance();
                let ty = self.ident()?;
                self.expect(&Tok::Comma)?;
                let field = self.ident()?;
                self.expect(&Tok::RParen)?;
                Ok(Expr::OffsetOf { ty, field })
            }
            Tok::Ident(s) => Ok(Expr::Ident(s)),
            Tok::Fn => {
                self.expect(&Tok::LParen)?;
                let mut params = Vec::new();
                let mut typed = Vec::new();
                if !self.check(&Tok::RParen) {
                    loop {
                        if matches!(self.peek(), Tok::Star | Tok::StarStar) {
                            return Err(format!(
                                "{}: only a function with a name can have a `*` parameter; write `fn f(*rest):`",
                                self.place(self.pos)
                            ));
                        }
                        let name = self.ident()?;
                        if name != "_" && params.contains(&name) {
                            return Err(self.declared_twice(self.pos - 1, "parameter", &name));
                        }
                        if self.eat(&Tok::Colon) {
                            typed.push((name.clone(), self.parse_type()?));
                        }
                        params.push(name);
                        if self.check(&Tok::Assign) {
                            return Err(format!(
                                "{}: only a function with a name can have default values; write `fn f(x = 1):`",
                                self.place(self.pos)
                            ));
                        }
                        if !self.comma_continues(&Tok::RParen) {
                            break;
                        }
                    }
                }
                self.expect(&Tok::RParen)?;
                let result = if self.eat(&Tok::Arrow) { Some(self.parse_type()?) } else { None };
                let expression_body = self.eat(&Tok::Assign);
                if !expression_body && !self.eat(&Tok::Colon) {
                    return Err(format!(
                        "{}: a function without a name goes on with `:` or `=` after its parameters, as in `fn(x) = x + 1`",
                        self.place(self.pos)
                    ));
                }
                // The statement around the function may have bindings waiting.
                let waiting = std::mem::take(&mut self.mprelude);
                let mut body = if expression_body {
                    vec![Stmt::Return(Some(self.parse_expr()?))]
                } else {
                    let around = (self.in_fn, self.in_loop);
                    (self.in_fn, self.in_loop) = (true, false);
                    let body = self.parse_lambda_body();
                    (self.in_fn, self.in_loop) = around;
                    body?
                };
                self.mprelude = waiting;
                validate_control_block(&body, true, false)?;
                lambda_types::add(&mut body, typed, result);
                Ok(Expr::Lambda { params, body })
            }
            Tok::LParen => {
                if self.eat(&Tok::RParen) {
                    return Ok(Expr::Nil);
                }
                let e = self.parse_expr()?;
                if self.eat(&Tok::Comma) {
                    let mut elems = vec![e];
                    if !self.check(&Tok::RParen) {
                        loop {
                            elems.push(self.parse_expr()?);
                            if !self.comma_continues(&Tok::RParen) {
                                break;
                            }
                        }
                    }
                    self.expect(&Tok::RParen)?;
                    Ok(Expr::List(elems))
                } else {
                    self.expect(&Tok::RParen)?;
                    Ok(e)
                }
            }
            Tok::LBracket => {
                let line = self.line() as u32;
                if self.check(&Tok::RBracket) {
                    self.advance();
                    return Ok(Expr::List(Vec::new()));
                }

                let first = self.parse_expr()?;
                // `[expr for x in iter if cond]` is a list comprehension; without
                // the `for` it is just a list literal. We parse the first element
                // either way, then branch on what follows.
                if self.check(&Tok::For) {
                    self.advance();
                    let list = self.list_comprehension(first, line)?;
                    self.expect(&Tok::RBracket)?;
                    return Ok(list);
                }
                let mut elems = vec![first];
                if self.comma_continues(&Tok::RBracket) {
                    loop {
                        elems.push(self.parse_expr()?);
                        if !self.comma_continues(&Tok::RBracket) {
                            break;
                        }
                    }
                }
                self.expect(&Tok::RBracket)?;
                Ok(Expr::List(elems))
            }
            Tok::LBrace => {
                let line = self.line() as u32;
                let mut entries = Vec::new();
                if !self.check(&Tok::RBrace) {
                    loop {
                        if self.check(&Tok::StarStar) {
                            return Err(format!(
                                "{}: `**` cannot put one map into another here; write `let m = d.copy()`, and `m.update(e)` adds the entries of `e`",
                                self.place(self.pos)
                            ));
                        }
                        let k = self.parse_expr()?;
                        if entries.is_empty() && self.check(&Tok::For) {
                            return Err(self.set_comprehension_error());
                        }
                        self.expect(&Tok::Colon)?;
                        let v = self.parse_expr()?;
                        if entries.is_empty() && self.check(&Tok::For) {
                            return self.map_comprehension(k, v, line);
                        }
                        entries.push((k, v));
                        if !self.comma_continues(&Tok::RBrace) {
                            break;
                        }
                    }
                }
                self.expect(&Tok::RBrace)?;
                Ok(Expr::Map(entries))
            }
            other => Err(format!(
                "{}: expected an expression, found {}",
                self.place_of(&other),
                other
            )),
        }
    }

    /// The body of a function without a name, after its `:`.
    fn parse_lambda_body(&mut self) -> PResult<Vec<Stmt>> {
        if !self.check(&Tok::Newline) {
            return self.parse_lambda_line();
        }
        let mut body = self.parse_block()?;
        if matches!(self.peek(), Tok::Comma | Tok::RParen | Tok::RBracket | Tok::RBrace) {
            // Inside brackets. A body of one expression gives its value there,
            // on the next line as on the same one.
            if let [Stmt::SrcLine(_), Stmt::ExprStmt(_)] = body[..] {
                if let Some(Stmt::ExprStmt(value)) = body.pop() {
                    body.push(Stmt::Return(Some(value)));
                }
            }
        } else if !matches!(self.peek(), Tok::Newline | Tok::Semi | Tok::Dedent | Tok::Eof) {
            // parse_block took the end of the last line and the block's Dedent,
            // so the enclosing statement would see the first token of the next
            // one and fail `end_stmt` (P3-05). Put the boundary back.
            self.toks.insert(self.pos, Token::without_text(Tok::Newline, self.line()));
        }
        Ok(body)
    }

    /// `fn(x): x + 1`, and one statement in its place: `fn(x): return x + 1`,
    /// `fn(x): raise x`, `fn(x): count += x`.
    fn parse_lambda_line(&mut self) -> PResult<Vec<Stmt>> {
        let line = self.line() as u32;
        match self.peek() {
            Tok::Return => {
                self.advance();
                let ends = matches!(
                    self.peek(),
                    Tok::Newline | Tok::Semi | Tok::Dedent | Tok::Eof | Tok::Comma | Tok::RParen | Tok::RBracket | Tok::RBrace
                );
                let value = if ends { None } else { Some(self.parse_expr()?) };
                Ok(vec![Stmt::Return(value)])
            }
            Tok::Raise => {
                self.advance();
                Ok(vec![Stmt::SrcLine(line), Stmt::Raise(self.parse_expr()?)])
            }
            _ => {
                let start = self.pos;
                let first = self.parse_expr()?;
                match self.parse_assignment(first, start)? {
                    Stmt::ExprStmt(value) => Ok(vec![Stmt::Return(Some(value))]),
                    store => {
                        let mut body = vec![Stmt::SrcLine(line)];
                        body.append(&mut self.mprelude);
                        body.push(store);
                        Ok(body)
                    }
                }
            }
        }
    }
}
