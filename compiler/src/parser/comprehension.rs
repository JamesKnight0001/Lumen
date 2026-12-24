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
//! A further `for`, as in `[a * b for a in xs for b in ys]`, is a loop inside the
//! first one, and its iterable is evaluated again for each element around it.
//!
//! A range is passed as its two ends, so that the loop over it stays a
//! counting loop and no list is built. The names starting with `#` cannot be
//! written in source, so they cannot meet a name of the program.

use super::unpacking::Names;
use super::*;

/// What follows the `for` of a comprehension.
struct Clause {
    names: Names,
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
        let names = self.parse_names()?;
        self.expect(&Tok::In)?;
        let iter = self.parse_bp(0)?;
        let mut cond = None;
        while self.eat(&Tok::If) {
            let next = self.parse_bp(0)?;
            cond = Some(match cond {
                Some(all) => Expr::Binary {
                    op: BinOp::And,
                    lhs: Box::new(all),
                    rhs: Box::new(next),
                },
                None => next,
            });
        }
        Ok(Clause { names, iter, cond })
    }

    /// The clause of each `for`, from after the first `for`.
    fn comprehension_clauses(&mut self) -> Result<Vec<Clause>, String> {
        let mut clauses = vec![self.comprehension_clause()?];
        while self.eat(&Tok::For) {
            clauses.push(self.comprehension_clause()?);
        }
        Ok(clauses)
    }

    /// The rest of a list comprehension, from after its first `for` to before
    /// the closing bracket. `line` is the line of the opening bracket.
    pub(super) fn list_comprehension(&mut self, elem: Expr, line: u32) -> Result<Expr, String> {
        let mut clauses = self.comprehension_clauses()?;
        if clauses.len() > 1 || clauses[0].names.names.len() > 1 {
            return Ok(self.comprehension_loop(Entry::Item(elem), clauses, line));
        }
        let mut clause = clauses.remove(0);
        Ok(Expr::ListComp {
            elem: Box::new(elem),
            var: clause.names.names.remove(0),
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
        let clauses = self.comprehension_clauses()?;
        self.expect(&Tok::RBrace)?;
        Ok(self.comprehension_loop(Entry::Pair(key, value), clauses, line))
    }

    /// The lambda call that a comprehension stands for.
    fn comprehension_loop(&mut self, entry: Entry, mut clauses: Vec<Clause>, line: u32) -> Expr {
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
        // The loops inside the first one, from the innermost out.
        let first = clauses.remove(0);
        for (i, clause) in clauses.into_iter().enumerate().rev() {
            let (var, iter, body) = self.clause_loop(clause, entry, &format!("#mcelement{id}_{i}"), line);
            entry = vec![Stmt::SrcLine(line), Stmt::For { var, iter, body }];
        }
        let (var, iter, entry) = self.clause_loop(first, entry, &temp("element"), line);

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

    /// Variable, iterable and body of the loop for one clause around `entry`.
    /// `element` names the element of a clause with several names.
    fn clause_loop(&self, clause: Clause, entry: Vec<Stmt>, element: &str, line: u32) -> (String, Expr, Vec<Stmt>) {
        let Clause {
            mut names,
            iter,
            cond,
        } = clause;
        let mut entry = match cond {
            Some(cond) => vec![
                Stmt::SrcLine(line),
                Stmt::If {
                    cond,
                    then: entry,
                    elifs: Vec::new(),
                    els: None,
                },
            ],
            None => entry,
        };
        if names.names.len() == 1 {
            return (names.names.remove(0), iter, entry);
        }
        let mut body = vec![Stmt::SrcLine(line)];
        let mut parts = element.to_string();
        if names.rest.is_some() {
            let split = names.split(Expr::Ident(parts.clone()));
            parts.push_str("_parts");
            body.push(Stmt::Let {
                name: parts.clone(),
                mutable: false,
                ty: Type::Unknown,
                value: split,
            });
        }
        for (i, name) in names.names.into_iter().enumerate() {
            body.push(Stmt::Let {
                name,
                mutable: false,
                ty: Type::Unknown,
                value: Expr::Index {
                    obj: Box::new(Expr::Ident(parts.clone())),
                    index: Box::new(Expr::Int(i as i64)),
                },
            });
        }
        body.append(&mut entry);
        (element.to_string(), iter, body)
    }

    /// `{x for x in xs}` builds a set in Python. Lumen has no such form.
    pub(super) fn set_comprehension_error(&self) -> String {
        format!(
            "{}: Lumen has no set comprehension; write `set.from_list([x for x in xs])`, or `{{key: value for x in xs}}` for a map",
            self.place(self.pos)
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
        assert!(message.contains("line 1, col 12: Lumen has no set comprehension"), "{message}");
        assert!(message.contains("set.from_list([x for x in xs])"), "{message}");
    }

    #[test]
    fn a_comprehension_can_have_several_loops_and_conditions() {
        for src in [
            "let m = {x: y for x in [1] for y in [2]}\n",
            "let l = [x + y for x in 0..3 if x if x > 1 for y, z in [[1, 2]] if z]\n",
        ] {
            assert_eq!(error(src), "", "{src}");
        }
    }

    #[test]
    fn a_comprehension_is_not_an_entry_after_another() {
        let message = error("let m = {1: 2, x: x for x in [1]}\n");
        assert!(message.contains("expected `}`, found `for`"), "{message}");
    }
}
