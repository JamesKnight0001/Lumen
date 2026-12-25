//! Short forms that the parser rewrites into what every engine knows
//! (LANG-77): `0 < x < 10`, `a, b = b, a`, a function inside a function, and
//! `pass`.
//!
//! The names starting with `#` cannot be written in source, so they cannot meet
//! a name of the program.

use super::*;

/// The operators that can stand in a chain: `lo <= x < hi` or `a == b == c`.
fn comparison(tok: &Tok) -> Option<BinOp> {
    Some(match tok {
        Tok::Lt => BinOp::Lt,
        Tok::LtEq => BinOp::Le,
        Tok::Gt => BinOp::Gt,
        Tok::GtEq => BinOp::Ge,
        Tok::EqEq => BinOp::Eq,
        Tok::NotEq => BinOp::Ne,
        _ => return None,
    })
}

/// The operator of `next` if it goes on with a chain that has `op` in it.
/// `a < b == c` is `(a < b) == c`, because `==` binds weaker than `<`.
fn next_link(op: BinOp, next: &Tok) -> Option<BinOp> {
    let equality = |op| matches!(op, BinOp::Eq | BinOp::Ne);
    comparison(next).filter(|next| equality(*next) == equality(op))
}

/// Whether evaluating `e` twice is the same as once. A read through a pointer
/// is not: it may be the register of a device.
fn repeatable(e: &Expr) -> bool {
    !crate::compound::runs_code(e) && !contains(e, &|e| matches!(e, Expr::Deref(_)))
}

fn contains(e: &Expr, test: &dyn Fn(&Expr) -> bool) -> bool {
    let mut found = test(e);
    e.for_each_child(&mut |child| found = found || contains(child, test));
    found
}

fn compare(op: BinOp, lhs: Expr, rhs: Expr) -> Expr {
    Expr::Binary {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
    }
}

fn bind(name: String, ty: Type, value: Expr) -> Stmt {
    Stmt::Let {
        name,
        mutable: false,
        ty,
        value,
    }
}

/// Whether `tok` compares, `in` and the `not` of `not in` included.
pub(super) fn compares(tok: &Tok) -> bool {
    comparison(tok).is_some() || matches!(tok, Tok::In | Tok::Not)
}

impl Parser {
    /// `lhs op rhs` with the rest of its chain. The comparison `op` stands at
    /// `at`, and `rhs` has been read.
    pub(super) fn comparison_from(&mut self, lhs: Expr, op: &Tok, at: usize, rhs: Expr) -> PResult<Expr> {
        // Python reads `x in xs == y` as `x in xs and xs == y`, which few expect.
        let is_in = matches!(op, Tok::In | Tok::Not);
        let other = match self.member_end {
            Some((end, inner)) if end == self.pos => Some(inner),
            _ if compares(self.peek()) && (is_in || matches!(self.peek(), Tok::In | Tok::Not)) => Some(self.pos),
            _ => None,
        };
        if let Some(other) = other {
            return Err(format!(
                "{}: `in` does not chain with another comparison; put one of them in parentheses, as in `(x in xs) == y`",
                self.place(at.max(other))
            ));
        }
        if is_in {
            self.member_end = Some((self.pos, at));
            let op = if *op == Tok::In { BinOp::In } else { BinOp::NotIn };
            return Ok(compare(op, lhs, rhs));
        }
        let op = comparison(op).expect("a comparison");
        if next_link(op, self.peek()).is_some() {
            return self.comparison_chain(lhs, op, rhs);
        }
        Ok(compare(op, lhs, rhs))
    }

    /// The rest of `first op second op third …`, from the second operator on.
    /// Each operand is evaluated once, from left to right, and only as long as
    /// the comparisons hold.
    fn comparison_chain(&mut self, first: Expr, op: BinOp, second: Expr) -> PResult<Expr> {
        let line = self.line();
        let mut rest = vec![(op, second)];
        while let Some(op) = next_link(op, self.peek()) {
            let (_, rbp) = Self::infix_bp(&self.advance()).expect("a comparison has a binding power");
            rest.push((op, self.parse_bp(rbp)?));
        }
        let is_await = |e: &Expr| matches!(e, Expr::Await(_));
        for i in 0..rest.len() - 1 {
            if !repeatable(&rest[i].1) && rest[i + 1..].iter().any(|(_, e)| contains(e, &is_await)) {
                return Err(format!(
                    "line {line}: `await` cannot follow a call in a chain of comparisons; bind the values to names first"
                ));
            }
        }
        Ok(self.lower_chain(first, rest))
    }

    /// `a < b < c` is `a < b and b < c`. If `b` may not be evaluated twice it
    /// is `(fn(#l, #r) = #l < #r and #r < c)(a, b)`.
    fn lower_chain(&mut self, lhs: Expr, mut rest: Vec<(BinOp, Expr)>) -> Expr {
        let (op, rhs) = rest.remove(0);
        if rest.is_empty() {
            return compare(op, lhs, rhs);
        }
        if repeatable(&rhs) {
            let first = compare(op, lhs, rhs.clone());
            return compare(BinOp::And, first, self.lower_chain(rhs, rest));
        }
        let id = self.mtemp;
        self.mtemp += 1;
        let (l, r) = (format!("#chl{id}"), format!("#chr{id}"));
        let first = compare(op, Expr::Ident(l.clone()), Expr::Ident(r.clone()));
        let others = self.lower_chain(Expr::Ident(r.clone()), rest);
        Expr::Call {
            callee: Box::new(Expr::Lambda {
                params: vec![l, r],
                body: vec![Stmt::Return(Some(compare(BinOp::And, first, others)))],
            }),
            args: vec![lhs, rhs],
        }
    }

    /// Whether a `=` stands between here and the end of the line, outside of
    /// brackets: `a, b` starts an assignment then.
    pub(super) fn assigns_on_this_line(&self) -> bool {
        let mut depth = 0i32;
        for t in &self.toks[self.pos..] {
            match t.tok {
                Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
                Tok::RParen | Tok::RBracket | Tok::RBrace => depth -= 1,
                Tok::Assign if depth == 0 => return true,
                Tok::Newline | Tok::Semi | Tok::Dedent | Tok::Eof => return false,
                _ => {}
            }
        }
        false
    }

    /// The rest of `a, b = x, y`, from the first comma on. All values are
    /// computed before the first is stored. One value is taken apart, as in
    /// `let a, b = pair`.
    pub(super) fn assign_several(&mut self, first: Expr, start: usize) -> PResult<Stmt> {
        let line = self.line();
        let mut targets = vec![first];
        while self.eat(&Tok::Comma) {
            targets.push(self.parse_expr()?);
        }
        self.expect(&Tok::Assign)?;
        if targets.iter().any(|t| {
            !matches!(t, Expr::Ident(_) | Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_))
        }) {
            return Err(format!(
                "{}: only names, fields and elements can stand before `=`, as in `a, b = b, a`",
                self.place(start)
            ));
        }
        let values = self.values_for(targets.len(), line)?;
        let star = targets.iter().find_map(|t| match t {
            Expr::Deref(name) => match &**name {
                Expr::Ident(name) => Some(name),
                _ => None,
            },
            _ => None,
        });
        if let (Some(name), 1) = (star, values.len()) {
            return Err(format!(
                "line {line}: `*{name}` stores through a pointer here; to collect what is left over in a list, write `let` before the first name"
            ));
        }
        let id = self.mtemp;
        self.mtemp += 1;
        let temps: Vec<Expr> = if values.len() == 1 {
            let all = format!("#as{id}");
            for value in values {
                self.mprelude.push(bind(all.clone(), Type::Unknown, value));
            }
            (0..targets.len())
                .map(|i| Expr::Index {
                    obj: Box::new(Expr::Ident(all.clone())),
                    index: Box::new(Expr::Int(i as i64)),
                })
                .collect()
        } else {
            let named = values.into_iter().enumerate().map(|(i, value)| {
                let name = format!("#as{id}_{i}");
                self.mprelude.push(bind(name.clone(), Type::Unknown, value));
                Expr::Ident(name)
            });
            named.collect()
        };
        let mut stores: Vec<Stmt> = targets
            .into_iter()
            .zip(temps)
            .map(|(target, value)| match target {
                Expr::Deref(ptr) => Stmt::DerefAssign { ptr: *ptr, value },
                target => Stmt::Assign { target, value },
            })
            .collect();
        let last = stores.pop().expect("two targets or more");
        self.mprelude.append(&mut stores);
        Ok(last)
    }

    /// The values behind the `=` of an assignment to `count` targets: as many,
    /// or a single one that holds them all.
    pub(super) fn values_for(&mut self, count: usize, line: usize) -> PResult<Vec<Expr>> {
        let values = self.parse_values()?;
        if values.len() != 1 && values.len() != count {
            return Err(format!(
                "line {line}: {count} names stand before `=` and {} values behind it",
                values.len()
            ));
        }
        Ok(values)
    }

    /// `fn f(a, b): …` inside a function is `let f = fn(a, b): …`. A parameter
    /// with a type becomes a `let` of that type at the start of the body. A
    /// default value goes into a variable before `f`, where call_args.rs finds
    /// it: `f#default_b`, which holds a literal, or a function that gives the
    /// value.
    /// An `async fn` gets the mark of nested_functions.rs.
    pub(super) fn nested_fn(&mut self) -> PResult<Stmt> {
        let is_async = self.eat_async_kw();
        self.expect(&Tok::Fn)?;
        let at = self.place(self.pos);
        let name = self.ident()?;
        let refuse = |what: &str| {
            Err(format!(
                "{at}: `{name}` is inside another function and cannot have {what}; move it out"
            ))
        };
        if self.check(&Tok::LBracket) {
            return refuse("type parameters");
        }
        let (params, is_method) = self.parse_params()?;
        if is_method {
            return refuse("a `self`");
        }
        if self.eat(&Tok::Arrow) {
            self.parse_type()?;
        }
        let mut names = Vec::new();
        let mut typed = Vec::new();
        let mut defaults = Vec::new();
        for p in params {
            if let Some(value) = p.default {
                let value = match value {
                    Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil => value,
                    value => Expr::Lambda { params: Vec::new(), body: vec![Stmt::Return(Some(value))] },
                };
                let holder = crate::call_args::default_holder(&name, &p.name);
                defaults.push(bind(holder, Type::Unknown, value));
            }
            if p.ty == Type::Unknown && !p.is_rest {
                names.push(p.name);
                continue;
            }
            let kind = if p.is_rest { "rest" } else { "arg" };
            let raw = format!("#{kind}{}_{}", self.mtemp, p.name);
            typed.push(bind(p.name, p.ty, Expr::Ident(raw.clone())));
            names.push(raw);
        }
        self.mtemp += 1;
        let written = if self.eat(&Tok::Assign) {
            let value = self.parse_expr()?;
            self.end_stmt()?;
            vec![Stmt::Return(Some(value))]
        } else {
            self.expect(&Tok::Colon)?;
            self.function_body()?
        };
        validate_control_block(&written, true, false)?;
        typed.extend(written);
        if is_async {
            crate::nested_functions::mark_async(&mut typed);
        }
        let function = Expr::Lambda {
            params: names,
            body: typed,
        };
        self.mprelude.append(&mut defaults);
        Ok(bind(name, Type::Unknown, function))
    }

    /// Whether the next statement is `pass`, which does nothing.
    pub(super) fn at_pass(&self) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s == "pass")
            && matches!(
                self.toks.get(self.pos + 1).map(|t| &t.tok),
                Some(Tok::Newline | Tok::Semi | Tok::Dedent | Tok::Eof) | None
            )
    }
}

#[cfg(test)]
mod tests {
    fn error(src: &str) -> String {
        crate::parse_program(src).err().map(|e| e.to_string()).unwrap_or_default()
    }

    #[test]
    fn wrong_uses_say_what_is_wrong() {
        for (src, want) in [
            ("a, b = 1, 2, 3\n", "2 names stand before `=` and 3 values behind it"),
            ("let a, b, c = 1, 2\n", "3 names stand before `=` and 2 values behind it"),
            ("a, 1 = 1, 2\n", "only names, fields and elements"),
            ("a, b\n", "expected the end of the line, found `,`"),
            ("fn f():\n    fn g[T](a: T): a\n", "cannot have type parameters"),
            ("fn f():\n    fn g(self): 1\n", "cannot have a `self`"),
            ("fn f():\n    while true:\n        fn g():\n            break\n", "break outside loop"),
        ] {
            let message = error(src);
            assert!(message.contains(want), "{src}{message}");
        }
    }

    #[test]
    fn a_name_pass_is_still_a_name() {
        assert_eq!(error("let pass = 1\nprint(pass)\npass = 2\n"), "");
    }
}
