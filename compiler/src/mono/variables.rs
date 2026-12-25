//! The types of variables that get more than one value. A generic call works
//! with what the variable holds when the program runs, so one type counts only
//! if every value has it.

use super::infer::{join, seal, Types};
use super::*;

/// The values of one function, or of the program outside functions.
struct Values<'a> {
    mono: &'a MonoCtx,
    types: Types,
    /// Variables with a type in the source: every value fits it.
    declared: HashSet<String>,
    /// How many places give the variable a value.
    places: HashMap<String, usize>,
    /// Those that got a value so far. A `let` hides an outer variable.
    own: HashSet<String>,
    /// Variables that other functions change.
    shared: HashSet<String>,
}

impl MonoCtx {
    /// The types of the variables of `f` that have several values or none, and
    /// the types that hold at its start.
    pub(super) fn variables_of(&self, f: &FnDef, owner: Option<&str>) -> (Types, Types) {
        let mut start = self.top.clone();
        let mut own = HashSet::new();
        let mut declared = HashSet::new();
        for p in &f.params {
            own.insert(p.name.clone());
            let ty = match owner {
                Some(s) if p.name == "self" => Type::Named(s.to_string()),
                _ => self.normal(&p.ty),
            };
            if ty != Type::Dynamic {
                declared.insert(p.name.clone());
            }
            start.insert(p.name.clone(), ty);
        }
        if self.strict {
            start.retain(|_, ty| *ty != Type::Dynamic);
            return (Types::new(), start);
        }
        let places = own.iter().map(|p| (p.clone(), 1)).collect();
        let values = Values { mono: self, types: start.clone(), declared, places, own, shared: HashSet::new() };
        let (several, _) = values.settle(&mut |v| v.block(&f.body));
        (several, start)
    }

    /// The same for the variables outside functions, with the types of all.
    pub(super) fn top_variables(&self, prog: &Program) -> (Types, Types) {
        let mut shared = HashSet::new();
        for item in prog {
            match item {
                Item::Fn(f) => changed_outside(f, &mut shared),
                Item::Struct(s) => s.methods.iter().for_each(|m| changed_outside(m, &mut shared)),
                _ => {}
            }
        }
        let values = Values {
            mono: self,
            types: self.top.clone(),
            declared: HashSet::new(),
            places: HashMap::new(),
            own: HashSet::new(),
            shared,
        };
        values.settle(&mut |v| {
            for item in prog {
                match item {
                    Item::Const { name, ty, value, .. } | Item::Static { name, ty, value, .. } => v.give(name, ty, value),
                    Item::Stmt(s) => v.stmt(s),
                    _ => {}
                }
            }
        })
    }
}

impl Values<'_> {
    /// Follow the code until no type changes any more. A type can only become
    /// less exact, so this ends soon.
    fn settle(mut self, code: &mut dyn FnMut(&mut Self)) -> (Types, Types) {
        code(&mut self);
        let places = self.places.clone();
        loop {
            let before = self.types.clone();
            code(&mut self);
            if self.types == before {
                break;
            }
        }
        let is_settled = |n: &String| places.get(n).is_some_and(|c| *c > 1) || self.shared.contains(n);
        let several = self.types.iter().filter(|(n, _)| is_settled(n) && !self.declared.contains(*n));
        (several.map(|(n, ty)| (n.clone(), ty.clone())).collect(), self.types)
    }

    fn give(&mut self, name: &str, ty: &Type, value: &Expr) {
        self.exprs(value);
        if *ty == Type::Unknown {
            let ty = self.mono.infer(value, &self.types);
            return self.bind(name, &ty, true);
        }
        let ty = self.mono.normal(ty);
        // The next one with the name may have no type, and the other way round.
        if self.own.contains(name) && self.types.get(name) != Some(&ty) {
            return self.bind(name, &Type::Dynamic, true);
        }
        self.bind(name, &ty, true);
        self.declared.insert(name.to_string());
    }

    fn bind(&mut self, name: &str, ty: &Type, is_new: bool) {
        *self.places.entry(name.to_string()).or_default() += 1;
        let hides = is_new && !self.own.contains(name);
        self.own.insert(name.to_string());
        let ty = match self.types.get(name) {
            _ if self.shared.contains(name) => Type::Dynamic,
            Some(old) if !hides => join(old, &seal(ty)),
            _ => seal(ty),
        };
        if ty == Type::Dynamic {
            self.declared.remove(name);
        }
        self.types.insert(name.to_string(), ty);
    }

    fn block(&mut self, block: &[Stmt]) {
        block.iter().for_each(|s| self.stmt(s));
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let { name, ty, value, .. } => return self.give(name, ty, value),
            Stmt::Assign { target: Expr::Ident(name), value } => {
                self.exprs(value);
                if !self.declared.contains(name) {
                    let ty = self.mono.infer(value, &self.types);
                    self.bind(name, &ty, false);
                }
                return;
            }
            Stmt::For { var, iter, .. } => {
                let ty = self.mono.item(iter, &self.types);
                self.bind(var, &ty, true);
            }
            Stmt::Try { catch_var, .. } => self.bind(catch_var, &Type::Dynamic, true),
            _ => {}
        }
        let (exprs, blocks) = parts(s);
        exprs.into_iter().for_each(|e| self.exprs(e));
        blocks.into_iter().for_each(|b| self.block(b));
    }

    /// The assignments in lambdas.
    fn exprs(&mut self, e: &Expr) {
        let names: &[String] = match e {
            Expr::Lambda { params, .. } => params,
            Expr::ListComp { var, .. } => std::slice::from_ref(var),
            _ => &[],
        };
        let hidden: Vec<_> = names.iter().map(|n| (n, self.types.insert(n.clone(), Type::Dynamic))).collect();
        if let Expr::Lambda { body, .. } = e {
            self.block(body);
        }
        e.for_each_child(&mut |c| self.exprs(c));
        for (n, ty) in hidden {
            match ty {
                Some(ty) => self.types.insert(n.clone(), ty),
                None => self.types.remove(n),
            };
        }
    }
}

/// The expressions and the blocks of a statement.
pub(super) fn parts(s: &Stmt) -> (Vec<&Expr>, Vec<&[Stmt]>) {
    match s {
        Stmt::Let { value: e, .. } | Stmt::ExprStmt(e) | Stmt::Raise(e) | Stmt::Return(Some(e)) | Stmt::Yield(Some(e)) => {
            (vec![e], vec![])
        }
        Stmt::Assign { target: a, value: b } | Stmt::DerefAssign { ptr: a, value: b } => (vec![a, b], vec![]),
        Stmt::If { cond, then, elifs, els } => {
            let exprs = std::iter::once(cond).chain(elifs.iter().map(|(c, _)| c));
            let blocks = std::iter::once(then).chain(elifs.iter().map(|(_, b)| b)).chain(els);
            (exprs.collect(), blocks.map(Vec::as_slice).collect())
        }
        Stmt::While { cond: e, body } | Stmt::For { iter: e, body, .. } => (vec![e], vec![body]),
        Stmt::Try { body, catch_body, .. } => (vec![], vec![body, catch_body]),
        Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => (vec![], vec![b]),
        Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => (vec![], vec![]),
    }
}

/// The variables that `f` assigns and does not make.
fn changed_outside(f: &FnDef, out: &mut HashSet<String>) {
    fn walk(block: &[Stmt], own: &mut HashSet<String>, out: &mut HashSet<String>) {
        for s in block {
            match s {
                Stmt::Let { name, .. } | Stmt::For { var: name, .. } => drop(own.insert(name.clone())),
                Stmt::Assign { target: Expr::Ident(name), .. } if !own.contains(name) => drop(out.insert(name.clone())),
                _ => {}
            }
            let (exprs, blocks) = parts(s);
            exprs.into_iter().for_each(|e| lambdas(e, own, out));
            blocks.into_iter().for_each(|b| walk(b, own, out));
        }
    }
    fn lambdas(e: &Expr, own: &mut HashSet<String>, out: &mut HashSet<String>) {
        if let Expr::Lambda { body, .. } = e {
            walk(body, own, out);
        }
        e.for_each_child(&mut |c| lambdas(c, own, out));
    }
    walk(&f.body, &mut f.params.iter().map(|p| p.name.clone()).collect(), out);
}
