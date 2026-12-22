//! Reusing repeated expressions.

use super::*;

pub(super) fn cse_function(f: &mut FnDef) -> bool {
    let mut used = HashSet::new();
    for p in &f.params {
        used.insert(backend_name(&p.name));
    }
    collect_backend_bindings(&f.body, &mut used);
    let mut counter = 0;
    cse_block(&mut f.body, &mut used, &mut counter)
}

pub(super) fn collect_backend_bindings(body: &[Stmt], used: &mut HashSet<String>) {
    for s in body {
        match s {
            Stmt::Let { name, .. } => {
                used.insert(backend_name(name));
            }
            Stmt::Assign {
                target: Expr::Ident(name),
                ..
            } => {
                used.insert(backend_name(name));
            }
            Stmt::If {
                then, elifs, els, ..
            } => {
                collect_backend_bindings(then, used);
                for (_, b) in elifs {
                    collect_backend_bindings(b, used);
                }
                if let Some(b) = els {
                    collect_backend_bindings(b, used);
                }
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } => {
                if let Stmt::For { var, .. } = s {
                    used.insert(backend_name(var));
                }
                collect_backend_bindings(body, used);
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                used.insert(backend_name(catch_var));
                collect_backend_bindings(body, used);
                collect_backend_bindings(catch_body, used);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                collect_backend_bindings(body, used)
            }
            _ => {}
        }
    }
}

pub(super) fn cse_block(body: &mut Vec<Stmt>, used: &mut HashSet<String>, counter: &mut u32) -> bool {
    let mut changed = false;
    for s in body.iter_mut() {
        match s {
            Stmt::If {
                then, elifs, els, ..
            } => {
                changed |= cse_block(then, used, counter);
                for (_, b) in elifs.iter_mut() {
                    changed |= cse_block(b, used, counter);
                }
                if let Some(b) = els {
                    changed |= cse_block(b, used, counter);
                }
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } => {
                changed |= cse_block(body, used, counter);
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                changed |= cse_block(body, used, counter);
                changed |= cse_block(catch_body, used, counter);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                changed |= cse_block(body, used, counter);
            }
            _ => {}
        }
    }

    let mut assigned: HashSet<String> = HashSet::new();
    for s in body.iter() {
        collect_assigns(s, &mut assigned);
    }

    let mut out: Vec<Stmt> = Vec::with_capacity(body.len());
    for mut s in std::mem::take(body) {
        let hoists = cse_stmt(&mut s, &assigned, used, counter);
        if !hoists.is_empty() {
            changed = true;
        }
        out.extend(hoists);
        out.push(s);
    }
    *body = out;
    changed
}

pub(super) fn cse_stmt(
    s: &mut Stmt,
    assigned: &HashSet<String>,
    used: &mut HashSet<String>,
    counter: &mut u32,
) -> Vec<Stmt> {
    let mut counts: HashMap<String, (Expr, usize)> = HashMap::new();
    each_expr(s, &mut |e| collect_cse(e, assigned, &mut counts));

    let mut hoistable: Vec<(String, Expr)> = counts
        .into_iter()
        .filter(|(_, (_, n))| *n >= 2)
        .map(|(k, (e, _))| (k, e))
        .collect();
    hoistable.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));

    let mut hoists = Vec::new();
    for (key, expr) in hoistable {
        let mut occ = 0usize;
        each_expr(s, &mut |e| occ += count_occurrences(e, &key));
        if occ < 2 {
            continue;
        }
        let name = loop {
            let candidate = format!("#cse_{}", *counter);
            *counter += 1;
            if used.insert(backend_name(&candidate)) {
                break candidate;
            }
        };
        each_expr(s, &mut |e| replace_occurrences(e, &key, &name));
        hoists.push(Stmt::Let {
            name,
            mutable: false,
            ty: Type::Unknown,
            value: expr,
        });
    }
    hoists
}

pub(super) fn cse_key(e: &Expr, assigned: &HashSet<String>) -> Option<String> {
    // CSE is only safe for pure, deterministic atoms, so we build keys ONLY from
    // int/float literals, never-reassigned idents (`!assigned`), and +/-/* over
    // those. Anything that could fault, call, or read a mutable binding returns
    // None and is never hoisted. Reassigned variables are excluded because their
    // value can differ between the two occurrences.
    fn atom_key(e: &Expr, assigned: &HashSet<String>) -> Option<String> {
        match e {
            Expr::Int(n) => Some(format!("i{}", n)),
            Expr::Float(x) => Some(format!("f{}", x.to_bits())),
            Expr::Ident(n) if !assigned.contains(n) => Some(format!("v{}", n)),
            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } => atom_key(expr, assigned).map(|k| format!("(neg {})", k)),
            Expr::Binary { op, lhs, rhs } if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) => {
                let l = atom_key(lhs, assigned)?;
                let r = atom_key(rhs, assigned)?;
                Some(format!("({:?} {} {})", op, l, r))
            }
            _ => None,
        }
    }
    match e {
        Expr::Binary {
            op: BinOp::Add | BinOp::Sub | BinOp::Mul,
            ..
        } => atom_key(e, assigned),
        Expr::Unary { op: UnOp::Neg, .. } => atom_key(e, assigned),
        _ => None,
    }
}

pub(super) fn collect_cse(e: &Expr, assigned: &HashSet<String>, counts: &mut HashMap<String, (Expr, usize)>) {
    if let Some(k) = cse_key(e, assigned) {
        let entry = counts.entry(k).or_insert_with(|| (e.clone(), 0));
        entry.1 += 1;
    }
    walk_kids(e, &mut |c| collect_cse(c, assigned, counts));
}

pub(super) fn count_occurrences(e: &Expr, key: &str) -> usize {
    if expr_match(e, key) {
        return 1;
    }
    let mut n = 0;
    walk_kids(e, &mut |c| n += count_occurrences(c, key));
    n
}

pub(super) fn replace_occurrences(e: &mut Expr, key: &str, name: &str) {
    if expr_match(e, key) {
        *e = Expr::Ident(name.to_string());
        return;
    }
    walk_kidsm(e, &mut |c| replace_occurrences(c, key, name));
}
