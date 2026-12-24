//! `for` loops with a `yield` or `await` in the body. The function stops in the
//! middle of such a loop, so the loop becomes a `while` whose position is kept
//! in variables. Other loops stay as they are.

use super::*;

/// `[value]` with the next item of an iterator, or nil after the last one. The
/// loop inside takes one item and no more, so an endless generator is fine.
const NEXT_ITEM: &str = r##"
fn __lm_next_item(items):
    for x in items:
        return [x]
    return nil

fn __lm_iterator(items):
    let it = items.__iter__()
    if not __lm_is_struct(it):
        raise "for-loop target is not iterable"
    return it
"##;

/// Raises when the map of a loop has another size than at the start, as other
/// loops do (`LumenMap::next_key`).
const STEADY: &str = r##"
fn __lm_steady(map, size):
    if len(map) != size:
        raise "the map changed its size during the loop; loop over its `.keys()` to add or remove meanwhile"
    return true
"##;

fn ident(name: &str) -> Expr {
    Expr::Ident(name.into())
}
fn binary(op: BinOp, lhs: Expr, rhs: Expr) -> Expr {
    Expr::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) }
}
fn call(name: &str, arg: Expr) -> Expr {
    Expr::Call { callee: Box::new(ident(name)), args: vec![arg] }
}
fn index(obj: &str, at: Expr) -> Expr {
    Expr::Index { obj: Box::new(ident(obj)), index: Box::new(at) }
}
fn has_type(var: &str, name: &str) -> Expr {
    binary(BinOp::Eq, call("type", ident(var)), Expr::Str(std::sync::Arc::new(name.into())))
}
fn declare(name: &str, value: Expr) -> Stmt {
    Stmt::Let { name: name.into(), mutable: true, ty: Type::Unknown, value }
}
fn assign(name: &str, value: Expr) -> Stmt {
    Stmt::Assign { target: ident(name), value }
}
fn when(cond: Expr, then: Vec<Stmt>, els: Option<Vec<Stmt>>) -> Stmt {
    Stmt::If { cond, then, elifs: Vec::new(), els }
}
fn advance(name: &str) -> Stmt {
    assign(name, binary(BinOp::Add, ident(name), Expr::Int(1)))
}

fn has_method(s: &StructDef, name: &str) -> bool {
    s.methods.iter().any(|m| m.name == name)
}

/// Which structs of the program a `for` loop can go through.
pub(super) fn has_iterator_structs(prog: &Program) -> bool {
    prog.iter().any(|item| {
        matches!(item, Item::Struct(s) if has_method(s, "__next__") || has_method(s, "__iter__"))
    })
}

impl Lowerer {
    pub(super) fn lower_single_for(
        &mut self,
        var: &str,
        iter: &Expr,
        fb: &mut Vec<Stmt>,
        out: &mut Vec<Stmt>,
    ) {
        let range_bounds = match iter {
            Expr::Range { lo, hi } => Some(((**lo).clone(), (**hi).clone())),
            Expr::Call { callee, args } if matches!(&**callee, Expr::Ident(n) if n == "range") => {
                match args.as_slice() {
                    [hi] => Some((Expr::Int(0), hi.clone())),
                    [lo, hi] => Some((lo.clone(), hi.clone())),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some((lo, hi)) = range_bounds {
            let cur = self.fresh("__lm_fi");
            let lim = self.fresh("__lm_fl");
            out.push(declare(&cur, lo));
            out.push(declare(&lim, hi));
            let mut body = vec![declare(var, ident(&cur)), advance(&cur)];
            body.append(fb);
            out.push(Stmt::While {
                cond: binary(BinOp::Lt, ident(&cur), ident(&lim)),
                body,
            });
            return;
        }

        let items = self.fresh("__lm_fit");
        let at = self.fresh("__lm_fidx");
        out.push(declare(&items, iter.clone()));
        out.push(declare(&at, Expr::Int(0)));
        let keys = Expr::Method {
            obj: Box::new(ident(&items)),
            name: "keys".into(),
            args: Vec::new(),
        };
        let map = self.fresh("__lm_fm");
        let size = self.fresh("__lm_fn");
        out.push(declare(&map, Expr::Nil));
        out.push(declare(&size, Expr::Int(0)));
        out.push(when(
            has_type(&items, "map"),
            vec![assign(&map, ident(&items)), assign(&size, call("len", ident(&map))), assign(&items, keys)],
            None,
        ));
        self.uses_steady = true;
        let mut steady = call("__lm_steady", ident(&map));
        if let Expr::Call { args, .. } = &mut steady {
            args.push(ident(&size));
        }
        let in_list = binary(
            BinOp::And,
            binary(BinOp::Or, binary(BinOp::Eq, ident(&map), Expr::Nil), steady),
            binary(BinOp::Lt, ident(&at), call("len", ident(&items))),
        );

        if !self.has_iterators {
            let mut body = vec![declare(var, index(&items, ident(&at))), advance(&at)];
            body.append(fb);
            out.push(Stmt::While { cond: in_list, body });
            return;
        }

        // The value can also be a generator or another iterator.
        self.uses_next_item = true;
        let steps = self.fresh("__lm_fst");
        let cell = self.fresh("__lm_fc");
        out.push(declare(&steps, call(crate::builtin_names::IS_STRUCT, ident(&items))));
        out.push(declare(&cell, Expr::Nil));
        out.push(when(
            ident(&steps),
            vec![assign(&items, call("__lm_iterator", ident(&items)))],
            None,
        ));
        let mut body = vec![
            when(
                ident(&steps),
                vec![
                    assign(&cell, call("__lm_next_item", ident(&items))),
                    when(binary(BinOp::Eq, ident(&cell), Expr::Nil), vec![Stmt::Break], None),
                ],
                Some(vec![when(
                    Expr::Unary { op: UnOp::Not, expr: Box::new(in_list) },
                    vec![Stmt::Break],
                    None,
                )]),
            ),
            declare(
                var,
                Expr::IfElse {
                    cond: Box::new(ident(&steps)),
                    then: Box::new(index(&cell, Expr::Int(0))),
                    els: Box::new(index(&items, ident(&at))),
                },
            ),
            advance(&at),
        ];
        body.append(fb);
        out.push(Stmt::While { cond: Expr::Bool(true), body });
    }

    /// Adds the functions that the loops call, and an `__iter__` to structs
    /// that are their own iterator, so that every struct has one.
    pub(super) fn add_loop_functions(&mut self, prog: &mut Program) {
        if self.uses_steady {
            self.extra_items
                .extend(crate::parse_program(STEADY).expect("the loop functions parse"));
        }
        if !self.uses_next_item {
            return;
        }
        for item in prog.iter_mut() {
            if let Item::Struct(s) = item {
                if has_method(s, "__next__") && !has_method(s, "__iter__") {
                    s.methods.push(make_method("__iter__", Vec::new(), vec![Stmt::Return(Some(Expr::SelfExpr))]));
                }
            }
        }
        self.extra_items
            .extend(crate::parse_program(NEXT_ITEM).expect("the loop functions parse"));
    }
}
