//! Several values at once: `let a, *rest = xs`, `for a, *rest in rows`,
//! `return a, b`, and slices with a step.
//!
//! What needs a loop is a call of a function in `stdlib/prelude.lm`, so every
//! engine runs the same code.

use super::*;

/// The names of a destructuring. One of them may collect what is left over.
pub(super) struct Names {
    pub names: Vec<String>,
    pub rest: Option<usize>,
    /// Names in parentheses, as in `for i, (a, b) in xs`. Their value goes to
    /// the variable first.
    groups: Vec<(String, Names)>,
}

fn helper(name: &str, args: Vec<Expr>) -> Expr {
    Expr::Call {
        callee: Box::new(Expr::Ident(name.to_string())),
        args,
    }
}

impl Names {
    /// An expression whose element `i` is the value of name `i`.
    pub fn split(&self, value: Expr) -> Expr {
        match self.rest {
            Some(at) => {
                let after = self.names.len() - at - 1;
                helper("__unpack", vec![value, Expr::Int(at as i64), Expr::Int(after as i64)])
            }
            None => value,
        }
    }

    /// Bind each name to its item of the variable `list`. If there is a
    /// `rest`, that is a list which `split` made.
    pub fn bind(self, list: &str, mutable: bool, out: &mut Vec<Stmt>) {
        let mut set = |name: String, value: Expr| {
            out.push(Stmt::Let { name, mutable, ty: Type::Unknown, value });
        };
        for (i, name) in self.names.into_iter().enumerate() {
            let (obj, index) = (Box::new(Expr::Ident(list.to_string())), Box::new(Expr::Int(i as i64)));
            set(name, Expr::Index { obj, index });
        }
        for (list, inner) in self.groups {
            inner.bind_all(list, mutable, out);
        }
    }

    /// The same for a variable that `split` has not seen.
    pub fn bind_all(self, mut list: String, mutable: bool, out: &mut Vec<Stmt>) {
        if self.rest.is_some() {
            let value = self.split(Expr::Ident(list.clone()));
            list.push_str("_parts");
            out.push(Stmt::Let { name: list.clone(), mutable: false, ty: Type::Unknown, value });
        }
        self.bind(&list, mutable, out);
    }
}

impl Parser {
    /// `a, b`, `a, *rest` or a single `a`.
    pub(super) fn parse_names(&mut self) -> PResult<Names> {
        let start = self.pos;
        let mut found = Names {
            names: Vec::new(),
            rest: None,
            groups: Vec::new(),
        };
        loop {
            if let Some(group) = self.parse_name_group()? {
                if found.names.is_empty() && !self.check(&Tok::Comma) {
                    return Ok(group);
                }
                let list = format!("#g{}", self.mtemp);
                self.mtemp += 1;
                found.names.push(list.clone());
                found.groups.push((list, group));
                if !self.eat(&Tok::Comma) {
                    break;
                }
                continue;
            }
            if self.check(&Tok::Star) {
                if found.rest.is_some() {
                    return Err(format!("{}: only one name can have a `*`", self.place(self.pos)));
                }
                self.advance();
                found.rest = Some(found.names.len());
            }
            found.names.push(self.ident()?);
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        if found.rest.is_some() && found.names.len() == 1 {
            let name = &found.names[0];
            return Err(format!(
                "{}: `*{name}` takes what other names leave over, and there are none; write `{name}`",
                self.place(start)
            ));
        }
        Ok(found)
    }

    /// `(a, b)`. One name needs no parentheses, so `(a)` is none.
    fn parse_name_group(&mut self) -> PResult<Option<Names>> {
        let start = self.pos;
        if !self.eat(&Tok::LParen) {
            return Ok(None);
        }
        let group = self.parse_names()?;
        if group.names.len() == 1 {
            self.pos = start;
            return Ok(None);
        }
        self.expect(&Tok::RParen)?;
        Ok(Some(group))
    }

    /// The value behind the `=` of `let a, b = …`.
    pub(super) fn value_for(&mut self, names: &Names) -> PResult<Expr> {
        let line = self.line();
        let mut values = if names.rest.is_some() {
            let values = self.parse_values()?;
            if values.len() > 1 && values.len() + 1 < names.names.len() {
                return Err(format!(
                    "line {line}: at least {} values are needed behind `=`, and there are {}",
                    names.names.len() - 1,
                    values.len()
                ));
            }
            values
        } else {
            self.values_for(names.names.len(), line)?
        };
        let value = if values.len() == 1 { values.remove(0) } else { Expr::List(values) };
        Ok(names.split(value))
    }

    /// One expression, or several with commas between them.
    pub(super) fn parse_values(&mut self) -> PResult<Vec<Expr>> {
        let mut values = vec![self.parse_expr()?];
        while self.check(&Tok::Comma) {
            let comma = self.pos;
            self.advance();
            if matches!(self.peek(), Tok::Newline | Tok::Semi | Tok::Dedent | Tok::Eof) {
                return Err(format!(
                    "{}: a value is missing after this `,`; a list of one value is `[x]`",
                    self.place(comma)
                ));
            }
            values.push(self.parse_expr()?);
        }
        Ok(values)
    }

    /// What `return` and `yield` give back: `a, b` is the list `[a, b]`.
    pub(super) fn parse_result(&mut self) -> PResult<Expr> {
        let mut values = self.parse_values()?;
        Ok(if values.len() == 1 { values.remove(0) } else { Expr::List(values) })
    }

    /// The rest of a slice of `obj`, from its first `:` to the `]`.
    pub(super) fn parse_slice(&mut self, obj: Expr, lo: Option<Expr>) -> PResult<Expr> {
        self.expect(&Tok::Colon)?;
        let bound = |p: &mut Parser| -> PResult<Option<Expr>> {
            let absent = matches!(p.peek(), Tok::RBracket | Tok::Colon);
            Ok(if absent { None } else { Some(p.parse_expr()?) })
        };
        let hi = bound(self)?;
        let step = if self.eat(&Tok::Colon) { bound(self)? } else { None };
        self.expect(&Tok::RBracket)?;
        Ok(match step {
            None => Expr::Slice {
                obj: Box::new(obj),
                lo: lo.map(Box::new),
                hi: hi.map(Box::new),
            },
            Some(step) => {
                let given = Expr::List(vec![Expr::Bool(lo.is_some()), Expr::Bool(hi.is_some())]);
                let [lo, hi] = [lo, hi].map(|b| b.unwrap_or(Expr::Int(0)));
                helper("__slice", vec![obj, lo, hi, step, given])
            }
        })
    }
}
