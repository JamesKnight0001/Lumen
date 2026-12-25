//! List patterns: `case ["go", place]:` and `case [first, *rest]:`.
//!
//! As in the payload of a variant, a value or a constant must be equal, and any
//! other name is a new variable. The pattern becomes a condition, which looks
//! at an item only after the length is right, and a list of variables with
//! their values.
use super::*;

#[derive(Default)]
pub(super) struct ListPattern {
    pub conds: Vec<Expr>,
    /// Each new variable and the item that it gets.
    pub names: Vec<(String, Expr)>,
    /// A `_` or a `*`: the pattern is more than one list to compare with.
    is_open: bool,
}

fn call(name: &str, args: Vec<Expr>) -> Expr {
    Expr::Call { callee: Box::new(Expr::Ident(name.into())), args }
}

impl Parser {
    /// The pattern at `[` or `(`, or `None` if it is a plain value there.
    pub(super) fn list_pattern(&mut self, subject: &Expr) -> PResult<Option<ListPattern>> {
        let start = self.pos;
        self.refuse_names_in_map()?;
        self.refuse_calls_beside_names()?;
        if !matches!(self.peek(), Tok::LBracket | Tok::LParen) || !self.has_pattern_name() {
            return Ok(None);
        }
        let mut found = ListPattern::default();
        self.list_items(subject, &mut found)?;
        if found.names.is_empty() && !found.is_open {
            self.pos = start;
            return Ok(None);
        }
        if matches!(self.peek(), Tok::Comma | Tok::Pipe) {
            return Err(format!(
                "{}: a pattern with names has no alternatives; write a `case` for each",
                self.place(self.pos)
            ));
        }
        Ok(Some(found))
    }

    /// `case {"id": n}:` takes `n` out of the map in Python.
    fn refuse_names_in_map(&self) -> PResult<()> {
        if !self.check(&Tok::LBrace) {
            return Ok(());
        }
        let mut depth = 0;
        for (i, t) in self.toks.iter().enumerate().skip(self.pos) {
            match &t.tok {
                Tok::LBrace | Tok::LBracket | Tok::LParen => depth += 1,
                Tok::RBrace | Tok::RBracket | Tok::RParen => depth -= 1,
                Tok::Ident(name)
                    if depth == 1
                        && self.toks[i - 1].tok == Tok::Colon
                        && !self.is_constant(name) =>
                {
                    if matches!(
                        self.toks.get(i + 1).map(|t| &t.tok),
                        Some(Tok::Comma | Tok::RBrace)
                    ) {
                        return Err(format!(
                            "{}: a `case` compares a whole map and takes no values out of it; test a key with \
                             `case m if \"id\" in m:` and read `m[\"id\"]` below it",
                            self.place(i)
                        ));
                    }
                }
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
        Ok(())
    }

    /// `case [x, Shape.circle(r)]:` has a pattern in a pattern.
    fn refuse_calls_beside_names(&self) -> PResult<()> {
        if !self.check(&Tok::LBracket) {
            return Ok(());
        }
        let (mut depth, mut name, mut call) = (0, false, None);
        for (i, t) in self.toks.iter().enumerate().skip(self.pos) {
            match &t.tok {
                Tok::LBrace | Tok::LBracket | Tok::LParen => depth += 1,
                Tok::RBrace | Tok::RBracket | Tok::RParen => depth -= 1,
                Tok::Ident(n) if depth == 1 => {
                    let starts = matches!(self.toks[i - 1].tok, Tok::LBracket | Tok::Comma | Tok::Star);
                    match self.toks.get(i + 1).map(|t| &t.tok) {
                        Some(Tok::Comma | Tok::RBracket) if starts => name |= !self.is_constant(n),
                        Some(Tok::LParen) => call = call.or(Some((i, n))),
                        _ => {}
                    }
                }
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
        match call {
            Some((at, n)) if name => Err(format!(
                "{}: a list pattern takes no `{n}(...)`; write a name for that item, and `match` it in the block",
                self.place(at)
            )),
            _ => Ok(()),
        }
    }

    /// Whether the brackets here have only what a pattern can have, and a name
    /// of a new variable, a `_` or a `*` among it.
    fn has_pattern_name(&self) -> bool {
        let (mut depth, mut commas, mut names) = (0, 0, false);
        for (i, t) in self.toks[self.pos..].iter().enumerate() {
            match &t.tok {
                Tok::LBracket | Tok::LParen => depth += 1,
                Tok::RBracket | Tok::RParen => depth -= 1,
                Tok::Comma => commas += 1,
                Tok::Star => names = true,
                Tok::Ident(name) => {
                    let next = self.toks.get(self.pos + i + 1).map(|t| &t.tok);
                    let before = &self.toks[self.pos + i - 1].tok;
                    if matches!(next, Some(Tok::LParen | Tok::LBracket)) {
                        return false;
                    }
                    names |= !self.is_constant(name) && next != Some(&Tok::Dot) && *before != Tok::Dot;
                }
                Tok::Str(_) | Tok::Int(_) | Tok::Float(_) | Tok::True | Tok::False | Tok::Nil => {}
                Tok::Minus | Tok::Dot | Tok::Pipe => {}
                _ => return false,
            }
            if depth == 0 {
                break;
            }
        }
        names && (commas > 0 || self.check(&Tok::LBracket))
    }

    fn list_items(&mut self, list: &Expr, found: &mut ListPattern) -> PResult<()> {
        let close = if self.eat(&Tok::LBracket) { Tok::RBracket } else { Tok::RParen };
        if close == Tok::RParen {
            self.expect(&Tok::LParen)?;
        }
        // The names are only known to fit when all items are read.
        let (at_length, first_name) = (found.conds.len(), found.names.len());
        found.conds.push(Expr::Nil);
        let slot = format!("#p{}", self.mtemp);
        self.mtemp += 1;
        let mut count = 0;
        let mut rest = None;
        while !self.check(&close) {
            let item = Expr::Index {
                obj: Box::new(Expr::Ident(slot.clone())),
                index: Box::new(Expr::Int(count)),
            };
            count += 1;
            if self.check(&Tok::Star) {
                if rest.is_some() {
                    return Err(format!("{}: only one name can have a `*`", self.place(self.pos)));
                }
                self.advance();
                rest = Some(count - 1);
                found.is_open = true;
            }
            if matches!(self.peek(), Tok::LBracket | Tok::LParen) {
                self.list_items(&item, found)?;
            } else if self.at_payload_value() {
                let mut values = Vec::new();
                self.parse_alternatives(&mut values)?;
                found.conds.push(eq_chain(&item, &values));
            } else {
                let at = self.pos;
                let name = self.ident()?;
                if name == "_" {
                    found.is_open = true;
                } else if found.names.iter().any(|(n, _)| *n == name) {
                    return Err(self.declared_twice(at, "name", &name));
                } else {
                    found.names.push((name, item));
                }
            }
            if !self.comma_continues(&close) {
                break;
            }
        }
        self.expect(&close)?;
        let fixed = count - i64::from(rest.is_some());
        let is_list = vec![list.clone(), Expr::Int(fixed), Expr::Bool(rest.is_some())];
        let parts = match rest {
            Some(at) => call("__unpack", vec![list.clone(), Expr::Int(at), Expr::Int(fixed - at)]),
            None => list.clone(),
        };
        found.conds[at_length] = call("__is_list", is_list);
        for e in found.conds[at_length + 1..].iter_mut() {
            replace(e, &slot, &parts);
        }
        for (_, e) in found.names[first_name..].iter_mut() {
            replace(e, &slot, &parts);
        }
        Ok(())
    }
}

/// Put `value` where the variable `name` stands.
fn replace(e: &mut Expr, name: &str, value: &Expr) {
    if matches!(e, Expr::Ident(n) if n == name) {
        *e = value.clone();
        return;
    }
    crate::builtin_names::children(e, &mut |c| replace(c, name, value));
}
