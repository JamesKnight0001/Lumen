//! Map comprehensions, and the error for a set comprehension.
//!
//! `{k: v for a, b in items if c}` is rewritten here, so no engine knows the
//! form. It becomes a lambda that is called once, with the iterable:
//!
//! ```text
//! (fn(#items):
//!     let #map = {}
//!     for #element in #items:
//!         let a = #element[0]
//!         let b = #element[1]
//!         if c:
//!             let #key = k
//!             let #value = v
//!             #map[#key] = #value
//!     return #map
//! )(items)
//! ```
//!
//! A range is passed as its two ends, so that the loop over it stays a
//! counting loop and no list is built. The names starting with `#` cannot be
//! written in source, so they cannot meet a name of the program.

use super::*;

impl Parser {
    /// The rest of a map comprehension, from its `for` to the closing brace.
    /// `line` is the line of the opening brace.
    pub(super) fn map_comprehension(
        &mut self,
        key: Expr,
        value: Expr,
        line: u32,
    ) -> Result<Expr, String> {
        self.expect(&Tok::For)?;
        let mut names = vec![self.ident()?];
        while self.eat(&Tok::Comma) {
            names.push(self.ident()?);
        }
        self.expect(&Tok::In)?;
        let iter = self.parse_bp(0)?;
        let cond = if self.eat(&Tok::If) {
            Some(self.parse_bp(0)?)
        } else {
            None
        };
        if self.check(&Tok::For) {
            return Err(format!(
                "line {}: a comprehension takes one `for`; write nested `for` loops that fill the map",
                self.line()
            ));
        }
        self.expect(&Tok::RBrace)?;

        let id = self.mtemp;
        self.mtemp += 1;
        let temp = |what: &str| format!("#mc{what}{id}");
        let ident = |name: &str| Expr::Ident(name.to_string());
        let bind = |name: String, value: Expr| Stmt::Let {
            name,
            mutable: false,
            ty: Type::Unknown,
            value,
        };
        let (map, key_temp, value_temp) = (temp("map"), temp("key"), temp("value"));

        let mut entry = vec![
            Stmt::SrcLine(line),
            bind(key_temp.clone(), key),
            bind(value_temp.clone(), value),
            Stmt::Assign {
                target: Expr::Index {
                    obj: Box::new(ident(&map)),
                    index: Box::new(ident(&key_temp)),
                },
                value: ident(&value_temp),
            },
        ];
        if let Some(cond) = cond {
            entry = vec![
                Stmt::SrcLine(line),
                Stmt::If {
                    cond,
                    then: entry,
                    elifs: Vec::new(),
                    els: None,
                },
            ];
        }

        let var = if names.len() == 1 {
            names.remove(0)
        } else {
            let element = temp("element");
            let mut body = vec![Stmt::SrcLine(line)];
            for (i, name) in names.into_iter().enumerate() {
                let part = Expr::Index {
                    obj: Box::new(ident(&element)),
                    index: Box::new(Expr::Int(i as i64)),
                };
                body.push(bind(name, part));
            }
            body.append(&mut entry);
            entry = body;
            element
        };

        let (params, args, iter) = match iter {
            Expr::Range { lo, hi } => {
                let (first, end) = (temp("lo"), temp("hi"));
                let range = Expr::Range {
                    lo: Box::new(ident(&first)),
                    hi: Box::new(ident(&end)),
                };
                (vec![first, end], vec![*lo, *hi], range)
            }
            other => {
                let items = temp("items");
                let loop_over = ident(&items);
                (vec![items], vec![other], loop_over)
            }
        };
        let body = vec![
            Stmt::SrcLine(line),
            bind(map.clone(), Expr::Map(Vec::new())),
            Stmt::For {
                var,
                iter,
                body: entry,
            },
            Stmt::SrcLine(line),
            Stmt::Return(Some(ident(&map))),
        ];
        Ok(Expr::Call {
            callee: Box::new(Expr::Lambda { params, body }),
            args,
        })
    }

    /// `{x for x in xs}` builds a set in Python. Lumen has no such form.
    pub(super) fn set_comprehension_error(&self) -> String {
        format!(
            "line {}: Lumen has no set comprehension; write `set.from_list([x for x in xs])`, or `{{key: value for x in xs}}` for a map",
            self.line()
        )
    }
}

#[cfg(test)]
mod tests {
    fn error(src: &str) -> String {
        crate::parse_program(src).err().map(|e| e.to_string()).unwrap_or_default()
    }

    #[test]
    fn map_comprehensions_parse_with_one_or_more_names() {
        for src in [
            "let m = {x: x for x in [1]}\n",
            "let m = {k: v for k, v in [[1, 2]] if v > 1}\n",
            "let m = {\n    i: {j: i for j in 0..i}\n    for i in 0..3\n}\n",
        ] {
            assert_eq!(error(src), "", "{src}");
        }
    }

    #[test]
    fn a_map_literal_with_the_key_for_is_still_a_literal() {
        assert_eq!(error("let m = {\"for\": 1, \"if\": 2,}\n"), "");
    }

    #[test]
    fn a_set_comprehension_names_what_to_write_instead() {
        let message = error("let s = {x for x in [1]}\n");
        assert!(message.contains("line 1: Lumen has no set comprehension"), "{message}");
        assert!(message.contains("set.from_list([x for x in xs])"), "{message}");
    }

    #[test]
    fn a_second_for_clause_is_refused_with_the_way_around_it() {
        let message = error("let m = {x: y for x in [1] for y in [2]}\n");
        assert!(message.contains("a comprehension takes one `for`"), "{message}");
    }

    #[test]
    fn a_comprehension_is_not_an_entry_after_another() {
        let message = error("let m = {1: 2, x: x for x in [1]}\n");
        assert!(message.contains("expected `}`, found `for`"), "{message}");
    }
}
