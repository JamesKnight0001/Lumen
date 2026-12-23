//! Map comprehensions, list comprehensions with several names, and the error
//! for a set comprehension.
//!
//! A list comprehension with one name is `Expr::ListComp`, which every engine
//! knows. The others are rewritten here, so no engine knows the form.
//! `{k: v for a, b in items if c}` becomes a lambda that is called once, with
//! the iterable:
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
//! `[e for a, b in items]` is the same with a list: `let #out = []`, and
//! `#out.push(e)` for each element.
//!
//! A range is passed as its two ends, so that the loop over it stays a
//! counting loop and no list is built. The names starting with `#` cannot be
//! written in source, so they cannot meet a name of the program.

use super::*;

/// What follows the `for` of a comprehension.
struct Clause {
    names: Vec<String>,
    iter: Expr,
    cond: Option<Expr>,
}

/// What a comprehension builds from each element that it keeps.
enum Entry {
    Item(Expr),
    Pair(Expr, Expr),
}

impl Parser {
    /// `names in iter if cond`, after the `for`.
    fn comprehension_clause(&mut self) -> Result<Clause, String> {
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
        Ok(Clause { names, iter, cond })
    }

    /// The rest of a list comprehension, from after its `for` to the closing
    /// bracket. `line` is the line of the opening bracket.
    pub(super) fn list_comprehension(&mut self, elem: Expr, line: u32) -> Result<Expr, String> {
        let mut clause = self.comprehension_clause()?;
        self.expect(&Tok::RBracket)?;
        if clause.names.len() > 1 {
            return Ok(self.comprehension_loop(Entry::Item(elem), clause, line));
        }
        Ok(Expr::ListComp {
            elem: Box::new(elem),
            var: clause.names.remove(0),
            iter: Box::new(clause.iter),
            cond: clause.cond.map(Box::new),
        })
    }

    /// The rest of a map comprehension, from its `for` to the closing brace.
    /// `line` is the line of the opening brace.
    pub(super) fn map_comprehension(
        &mut self,
        key: Expr,
        value: Expr,
        line: u32,
    ) -> Result<Expr, String> {
        self.expect(&Tok::For)?;
        let clause = self.comprehension_clause()?;
        if self.check(&Tok::For) {
            return Err(format!(
                "line {}: a comprehension takes one `for`; write nested `for` loops that fill the map",
                self.line()
            ));
        }
        self.expect(&Tok::RBrace)?;
        Ok(self.comprehension_loop(Entry::Pair(key, value), clause, line))
    }

    /// The lambda call that a comprehension stands for.
    fn comprehension_loop(&mut self, entry: Entry, clause: Clause, line: u32) -> Expr {
        let Clause {
            mut names,
            iter,
            cond,
        } = clause;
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
        let out = temp("out");

        let (empty, mut entry) = match entry {
            Entry::Item(elem) => (
                Expr::List(Vec::new()),
                vec![
                    Stmt::SrcLine(line),
                    Stmt::ExprStmt(Expr::Method {
                        obj: Box::new(ident(&out)),
                        name: "push".to_string(),
                        args: vec![elem],
                    }),
                ],
            ),
            Entry::Pair(key, value) => {
                let (key_temp, value_temp) = (temp("key"), temp("value"));
                let store = vec![
                    Stmt::SrcLine(line),
                    bind(key_temp.clone(), key),
                    bind(value_temp.clone(), value),
                    Stmt::Assign {
                        target: Expr::Index {
                            obj: Box::new(ident(&out)),
                            index: Box::new(ident(&key_temp)),
                        },
                        value: ident(&value_temp),
                    },
                ];
                (Expr::Map(Vec::new()), store)
            }
        };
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
            bind(out.clone(), empty),
            Stmt::For {
                var,
                iter,
                body: entry,
            },
            Stmt::SrcLine(line),
            Stmt::Return(Some(ident(&out))),
        ];
        Expr::Call {
            callee: Box::new(Expr::Lambda { params, body }),
            args,
        }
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
    fn list_comprehensions_parse_with_several_names() {
        for src in [
            "let l = [a + b for a, b in [[1, 2]]]\n",
            "let l = [c for a, b, c in [[1, 2, 3]] if a]\n",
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
