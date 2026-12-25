//! Structs in `@nogc` functions are values, as in C: `let b = a`, `b = a`, a
//! parameter, a field and `return` copy them. The LLVM backend keeps them in
//! memory of the function. The interpreters share structs like the rest of the
//! language does, so they run a changed function that makes the copies.
use crate::ast::*;
use crate::builtin_names::Part;
use crate::interp::Value;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

/// What the interpreters need to run the `@nogc` functions of a program.
pub(crate) struct LowLevel {
    structs: HashSet<String>,
    numbers: crate::machine_numbers::Machine,
}

impl LowLevel {
    pub(crate) fn new(prog: &Program, cabi: &crate::cabi::CLayout) -> LowLevel {
        LowLevel { structs: names(prog), numbers: crate::machine_numbers::Machine::new(prog, cabi) }
    }

    /// `f` as an interpreter runs it.
    pub(crate) fn for_interpreters(&self, f: &FnDef) -> FnDef {
        self.lowered(f, None)
    }

    /// The method `f` of the struct `of` as an interpreter runs it.
    pub(crate) fn method(&self, f: &FnDef, of: &str) -> FnDef {
        self.lowered(f, Some(Type::Named(of.into())))
    }

    /// The functions that take the address of a struct for the receiver of its
    /// `@nogc` methods: `p.area()` is `#Shape.area(p)` for a pointer `p`.
    pub(crate) fn methods_by_address(&self, prog: &Program) -> Vec<FnDef> {
        let mut all = Vec::new();
        for item in prog {
            let s = match item {
                Item::Struct(s) if self.structs.contains(&s.name) => s,
                _ => continue,
            };
            let this = Type::Ptr(Box::new(Type::Named(s.name.clone())));
            for m in s.methods.iter().filter(|m| m.has_attr("nogc")) {
                let mut f = self.lowered(m, Some(this.clone()));
                f.name = crate::machine_numbers::by_address(&s.name, &m.name);
                f.is_method = false;
                f.params[0].ty = this.clone();
                all.push(f);
            }
        }
        all
    }

    fn lowered(&self, f: &FnDef, this: Option<Type>) -> FnDef {
        let mut f = f.clone();
        if f.has_attr("nogc") || f.abi.is_some() {
            self.numbers.apply(&mut f, this);
            copy_structs(&mut f, &self.structs);
        }
        f
    }
}

/// `prog` as the assembly backend compiles it, if it has functions for C: their
/// numbers have the types of the machine, and their structs are values.
pub(crate) fn for_assembly(prog: &Program, cabi: &crate::cabi::CLayout) -> Option<Program> {
    let for_c = |item: &Item| matches!(item, Item::Fn(f) if f.abi.is_some());
    if !prog.iter().any(for_c) {
        return None;
    }
    let low_level = LowLevel::new(prog, cabi);
    let lowered = |item: &Item| match item {
        Item::Fn(f) => Item::Fn(low_level.lowered(f, None)),
        other => other.clone(),
    };
    Some(prog.iter().map(lowered).collect())
}

/// The names of the structs of `prog` that low-level code can use.
fn names(prog: &Program) -> HashSet<String> {
    let low_level = |item: &Item| match item {
        Item::Struct(s) if s.repr_c || s.packed || s.is_union => Some(s.name.clone()),
        _ => None,
    };
    prog.iter().filter_map(low_level).collect()
}

fn copy_structs(f: &mut FnDef, structs: &HashSet<String>) {
    let mut known = Known { structs, arrays: HashSet::new() };
    known.block(&mut f.body);
    let is_struct = |ty: &Type| matches!(ty, Type::Named(n) if structs.contains(n));
    let copies = f.params.iter().filter(|p| is_struct(&p.ty)).map(|p| copied(&p.name));
    let copies: Vec<Stmt> = copies.collect();
    f.body.splice(0..0, copies);
}

fn call(name: &str, e: Expr) -> Expr {
    Expr::Method { obj: Box::new(Expr::Ident("#types".into())), name: name.into(), args: vec![e] }
}

fn replace(e: &mut Expr, name: &str) {
    *e = call(name, std::mem::replace(e, Expr::Nil));
}

fn copied(name: &str) -> Stmt {
    let value = call("copy", Expr::Ident(name.into()));
    Stmt::Let { name: name.into(), mutable: true, ty: Type::Unknown, value }
}

/// Copy the value of `e` if it can be a struct that has another place.
fn value(e: &mut Expr) {
    match e {
        Expr::Ident(_) | Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_) => {
            replace(e, "copy");
        }
        // The items of an array of fixed length.
        Expr::List(items) => items.iter_mut().for_each(value),
        Expr::IfElse { then, els, .. } => {
            value(then);
            value(els);
        }
        _ => {}
    }
}

struct Known<'a> {
    structs: &'a HashSet<String>,
    /// The variables of the function that hold an array of fixed length.
    arrays: HashSet<String>,
}

impl Known<'_> {
    /// The fields of a new struct in `e` are copies.
    fn parts(&self, e: &mut Expr) {
        crate::builtin_names::children(e, &mut |c| self.parts(c));
        let makes = |callee: &Expr| matches!(callee, Expr::Ident(n) if self.structs.contains(n));
        match e {
            Expr::Call { callee, args } if makes(callee) => args.iter_mut().for_each(value),
            Expr::NamedCall { callee, args } if makes(callee) => args.iter_mut().for_each(|(_, a)| value(a)),
            Expr::Slice { .. } => replace(e, "slice"),
            _ => {}
        }
    }

    fn block(&mut self, body: &mut [Stmt]) {
        for s in body {
            for part in crate::builtin_names::parts(s) {
                match part {
                    Part::Expr(e) => self.parts(e),
                    Part::Block(b) => self.block(b),
                }
            }
            match s {
                Stmt::Let { name, ty, value: v, .. } => {
                    let from_array = matches!(v, Expr::Ident(n) if self.arrays.contains(n));
                    if matches!(ty, Type::Array(..)) || from_array {
                        self.arrays.insert(name.clone());
                    }
                    self.whole(v);
                }
                Stmt::For { var, iter, body, .. } if !matches!(iter, Expr::Range { .. }) => {
                    let item = copied(var);
                    body.insert(0, item);
                }
                Stmt::Assign { value: v, .. } | Stmt::Return(Some(v)) => self.whole(v),
                _ => {}
            }
        }
    }

    /// An array is copied too, as a list of its items. A slice stays a view.
    fn whole(&self, e: &mut Expr) {
        match e {
            Expr::Ident(n) if self.arrays.contains(n) => replace(e, "copy_array"),
            _ => value(e),
        }
    }
}

/// A struct with new fields. Anything else is itself.
pub(crate) fn copy(v: &Value) -> Value {
    match v {
        Value::Struct { name, fields } => {
            let copied = fields.borrow().iter().map(|(n, v)| (n.clone(), field(v))).collect();
            Value::Struct { name: name.clone(), fields: Rc::new(RefCell::new(copied)) }
        }
        other => other.clone(),
    }
}

/// Every item of an array, or of a struct with arrays, is new.
pub(crate) fn field(v: &Value) -> Value {
    match v {
        Value::List(items) => Value::List(Rc::new(RefCell::new(items.borrow().iter().map(field).collect()))),
        other => copy(other),
    }
}
