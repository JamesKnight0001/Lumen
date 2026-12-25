//! Numbers in `@nogc` functions have the types of the machine: an `u8` holds 0
//! to 255, a `u64` divides without a sign, and `+` wraps around. The native
//! back end computes with these types itself. The interpreters know only `int`
//! and `float`, so this pass finds the type of each number, by the rules of
//! `llvm_nogc`, and lets the operators that depend on it call `#types.machine`.
//!
//! An integer is held by its bits: a `u64` above 2^63 is a negative `int`, as it
//! is outside `@nogc` functions.
use crate::ast::*;
use crate::builtin_names::{children, parts, Part};
use crate::cabi::CLayout;
use crate::interp::Value;
use crate::llvm_nogc::{math_result, module_result, NativeTy};
use std::collections::HashMap;

/// What `#types.machine` does. The number is its first argument.
#[derive(Clone, Copy)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Shl,
    Shr,
    Lt,
    Le,
    Gt,
    Ge,
    Min,
    Max,
    Neg,
    Abs,
    Not,
    /// From the type to the one whose code is the last argument.
    Convert,
    /// An argument of any kind to the type.
    Adopt,
}

const OPS: [Op; 19] = [
    Op::Add, Op::Sub, Op::Mul, Op::Div, Op::FloorDiv, Op::Mod, Op::Shl, Op::Shr, Op::Lt, Op::Le, Op::Gt, Op::Ge, Op::Min, Op::Max,
    Op::Neg, Op::Abs, Op::Not, Op::Convert, Op::Adopt,
];

/// The types that the pass knows. Their place is their code.
const TYPES: [NativeTy; 11] = [
    NativeTy::I8, NativeTy::I16, NativeTy::I32, NativeTy::I64, NativeTy::U8, NativeTy::U16, NativeTy::U32,
    NativeTy::U64, NativeTy::F32, NativeTy::F64, NativeTy::Bool,
];

fn code(ty: &NativeTy) -> Option<i64> {
    TYPES.iter().position(|t| t == ty).map(|i| i as i64)
}

/// The value of `#types.machine(op, type, a, b)`.
pub(crate) fn machine(args: &[Value]) -> Result<Value, String> {
    let [Value::Int(op), Value::Int(ty), a, b] = args else {
        return Err("`#types.machine` takes two codes and two values".into());
    };
    let (Some(op), Some(ty)) = (OPS.get(*op as usize), TYPES.get(*ty as usize)) else {
        return Err("unknown code for `#types.machine`".into());
    };
    match (op, a, b) {
        (Op::Convert, a, Value::Int(to)) => Ok(convert(a, ty, &TYPES[*to as usize])),
        (Op::Adopt, a, _) => {
            let from = match a {
                Value::Int(_) => NativeTy::I64,
                Value::Bool(_) => NativeTy::Bool,
                _ => NativeTy::F64,
            };
            Ok(convert(a, &from, ty))
        }
        (_, Value::Int(a), Value::Int(b)) => integers(*op, ty, *a, *b),
        (_, Value::Float(a), Value::Float(b)) => Ok(floats(*op, ty, *a, *b)),
        // A value whose type the pass did not find.
        _ => Err("this `@nogc` function mixes types that only a native program can compute, use `lumen build`".into()),
    }
}

fn integers(op: Op, ty: &NativeTy, a: i64, b: i64) -> Result<Value, String> {
    let bits = ty.bit_width() as i64;
    let unsigned = matches!(ty, NativeTy::U64);
    let (ua, ub) = (a as u64, b as u64);
    let order = if unsigned { ua.cmp(&ub) } else { a.cmp(&b) };
    let n = match op {
        Op::Add => a.wrapping_add(b),
        Op::Sub => a.wrapping_sub(b),
        Op::Mul => a.wrapping_mul(b),
        Op::Div | Op::FloorDiv | Op::Mod if b == 0 => return Err("division by zero".into()),
        Op::Div | Op::FloorDiv if unsigned => (ua / ub) as i64,
        Op::Div => a.wrapping_div(b),
        Op::FloorDiv => {
            let q = a.wrapping_div(b);
            q.wrapping_sub((a.wrapping_rem(b) != 0 && (a ^ b) < 0) as i64)
        }
        Op::Mod if unsigned => (ua % ub) as i64,
        Op::Mod => a.wrapping_rem(b),
        // A count that is not in the width moves every bit out.
        Op::Shl if (0..bits).contains(&b) => a << b,
        Op::Shr if ty.is_unsigned() && (0..bits).contains(&b) => (ua >> b) as i64,
        Op::Shl => 0,
        Op::Shr if ty.is_unsigned() => 0,
        Op::Shr => a >> if (0..bits).contains(&b) { b } else { bits - 1 },
        Op::Lt => return Ok(Value::Bool(order.is_lt())),
        Op::Le => return Ok(Value::Bool(order.is_le())),
        Op::Gt => return Ok(Value::Bool(order.is_gt())),
        Op::Ge => return Ok(Value::Bool(order.is_ge())),
        Op::Min if order.is_le() => a,
        Op::Max if order.is_ge() => a,
        Op::Min | Op::Max => b,
        Op::Neg => a.wrapping_neg(),
        Op::Abs => a.wrapping_abs(),
        Op::Not => !a,
        Op::Convert | Op::Adopt => a,
    };
    Ok(Value::Int(ty.cut(n)))
}

fn floats(op: Op, ty: &NativeTy, a: f64, b: f64) -> Value {
    let x = match op {
        Op::Add => a + b,
        Op::Sub => a - b,
        Op::Mul => a * b,
        Op::Div => a / b,
        Op::FloorDiv if matches!(ty, NativeTy::F32) => ((a / b) as f32).floor() as f64,
        Op::FloorDiv => (a / b).floor(),
        Op::Mod => a % b,
        // The first of two that are equal, as 0.0 and -0.0 are.
        Op::Min | Op::Max if a == b => a,
        Op::Min => a.min(b),
        Op::Max => a.max(b),
        Op::Neg => -a,
        _ => a,
    };
    // An operation on two `f32` in `f64`, rounded once more, gives the same.
    Value::Float(if matches!(ty, NativeTy::F32) { x as f32 as f64 } else { x })
}

fn convert(v: &Value, from: &NativeTy, to: &NativeTy) -> Value {
    match (v, to) {
        (Value::Int(n), NativeTy::F32) if *from == NativeTy::U64 => Value::Float(*n as u64 as f32 as f64),
        (Value::Int(n), NativeTy::F32) => Value::Float(*n as f32 as f64),
        (Value::Int(n), NativeTy::F64) if *from == NativeTy::U64 => Value::Float(*n as u64 as f64),
        (Value::Int(n), NativeTy::F64) => Value::Float(*n as f64),
        (Value::Int(n), NativeTy::Bool) => Value::Bool(*n != 0),
        (Value::Int(n), _) => Value::Int(to.cut(*n)),
        (Value::Bool(b), NativeTy::F32 | NativeTy::F64) => Value::Float(*b as u8 as f64),
        (Value::Bool(b), to) if to.is_int() => Value::Int(*b as i64),
        (Value::Float(x), NativeTy::F32) => Value::Float(*x as f32 as f64),
        (Value::Float(x), NativeTy::Bool) => Value::Bool(*x != 0.0),
        // The nearest one for a number that does not fit, see `ng_whole`.
        (Value::Float(x), NativeTy::U64) if *x >= 0.0 => Value::Int(*x as u64 as i64),
        (Value::Float(x), NativeTy::I64 | NativeTy::U64 | NativeTy::U32) => Value::Int(to.cut(*x as i64)),
        (Value::Float(x), to) if to.is_int() => Value::Int(to.cut(*x as i32 as i64)),
        (v, _) => v.clone(),
    }
}

fn call(op: Op, ty: &NativeTy, a: Expr, b: Expr) -> Option<Expr> {
    let args = vec![Expr::Int(op as i64), Expr::Int(code(ty)?), a, b];
    Some(Expr::Method { obj: Box::new(Expr::Ident("#types".into())), name: "machine".into(), args })
}

/// `value`, which can be of any kind, as a number of type `ty`.
pub(crate) fn adopt(ty: &NativeTy, value: Expr) -> Option<Expr> {
    call(Op::Adopt, ty, value, Expr::Nil)
}

fn take(e: &mut Expr) -> Expr {
    std::mem::replace(e, Expr::Nil)
}

fn is_number(ty: &NativeTy) -> bool {
    code(ty).is_some()
}

/// Lets `e`, of type `from`, have type `to`.
fn coerce(e: &mut Expr, from: &NativeTy, to: &NativeTy) {
    if from == to || !is_number(from) || !is_number(to) {
        return;
    }
    let narrows = match (from, to) {
        (NativeTy::Bool, _) | (_, NativeTy::Bool) => true,
        (NativeTy::F32, NativeTy::F64) => false,
        (a, b) if a.is_int() && b.is_int() && b.bit_width() < 64 => {
            b.bit_width() < a.bit_width() || (a.is_unsigned() != b.is_unsigned() && !(a.is_unsigned() && b.bit_width() > a.bit_width()))
        }
        (a, b) => !(a.is_int() && b.is_int()),
    };
    if narrows {
        let (Some(to), a) = (code(to), take(e)) else { return };
        *e = call(Op::Convert, from, a, Expr::Int(to)).expect("a number");
    }
}

type Signature = (Vec<NativeTy>, NativeTy);

/// The name of the function for the method `name` of a struct behind a pointer.
pub(crate) fn by_address(of: &str, name: &str) -> String {
    format!("#{of}.{name}")
}

/// What the pass knows about the program.
pub(crate) struct Machine {
    cabi: CLayout,
    fns: HashMap<String, Signature>,
    statics: HashMap<String, Type>,
}

impl Machine {
    pub(crate) fn new(prog: &Program, cabi: &CLayout) -> Machine {
        let ty = |t: &Type| NativeTy::from_ast(t, cabi).unwrap_or(NativeTy::Void);
        let sig = |params: &[Param], ret: &Type| (params.iter().map(|p| ty(&p.ty)).collect(), ty(ret));
        let mut fns = HashMap::new();
        let mut statics = HashMap::new();
        for item in prog {
            match item {
                Item::Fn(f) => {
                    fns.insert(f.name.clone(), sig(&f.params, &f.ret));
                }
                Item::Struct(s) => {
                    for m in s.methods.iter().filter(|m| m.has_attr("nogc")) {
                        fns.insert(by_address(&s.name, &m.name), sig(&m.params, &m.ret));
                    }
                }
                Item::ExternBlock(b) => {
                    fns.extend(b.fns.iter().map(|f| (f.name.clone(), sig(&f.params, &f.ret))));
                    statics.extend(b.statics.iter().map(|s| (s.name.clone(), s.ty.clone())));
                }
                Item::Static { name, ty, .. } => {
                    statics.insert(name.clone(), ty.clone());
                }
                _ => {}
            }
        }
        Machine { cabi: cabi.clone(), fns, statics }
    }

    /// Gives the numbers of `f` their machine types. `this` is the type of the
    /// `self` of a method.
    pub(crate) fn apply(&self, f: &mut FnDef, this: Option<Type>) {
        let mut vars: HashMap<String, Type> = f.params.iter().map(|p| (p.name.clone(), p.ty.clone())).collect();
        vars.extend(this.map(|ty| ("self".to_string(), ty)));
        let ret = NativeTy::from_ast(&f.ret, &self.cabi).unwrap_or(NativeTy::Void);
        Body { machine: self, vars, ret }.block(&mut f.body);
        let adopted = f.params.iter().filter_map(|p| {
            let ty = NativeTy::from_ast(&p.ty, &self.cabi).ok()?;
            // Any `int` is an `i64`, and any `float` an `f64`.
            if matches!(ty, NativeTy::I64 | NativeTy::U64 | NativeTy::Bool) {
                return None;
            }
            let value = adopt(&ty, Expr::Ident(p.name.clone()))?;
            Some(Stmt::Let { name: p.name.clone(), mutable: true, ty: Type::Unknown, value })
        });
        let adopted: Vec<Stmt> = adopted.collect();
        f.body.splice(0..0, adopted);
    }
}

struct Body<'a> {
    machine: &'a Machine,
    vars: HashMap<String, Type>,
    ret: NativeTy,
}

impl Body<'_> {
    fn block(&mut self, body: &mut [Stmt]) {
        for s in body {
            self.stmt(s);
        }
    }

    fn native(&self, ty: &Type) -> Option<NativeTy> {
        NativeTy::from_ast(ty, &self.machine.cabi).ok().filter(|t| *t != NativeTy::Void)
    }

    fn stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Let { name, ty, value, .. } => {
                let target = if *ty == Type::Unknown { self.infer(value) } else { self.native(ty) };
                if let Some(target) = target {
                    self.value(value, &target);
                    let known = if *ty == Type::Unknown { target.to_ast() } else { ty.clone() };
                    if target.is_ptr() {
                        // The interpreters find fields behind it by this type.
                        *ty = known.clone();
                    }
                    self.vars.insert(name.clone(), known);
                } else {
                    self.expr(value, None);
                }
            }
            Stmt::Assign { target, value } => {
                let ty = self.infer(target);
                self.inside(target);
                match ty {
                    Some(ty) => self.value(value, &ty),
                    None => drop(self.expr(value, None)),
                }
            }
            Stmt::DerefAssign { ptr, value } => {
                let ty = self.infer(&Expr::Deref(Box::new(ptr.clone())));
                self.expr(ptr, None);
                match ty {
                    Some(ty) => self.value(value, &ty),
                    None => drop(self.expr(value, None)),
                }
            }
            Stmt::Return(Some(e)) => match self.ret.clone() {
                NativeTy::Void => drop(self.expr(e, None)),
                ret => self.value(e, &ret),
            },
            Stmt::If { cond, then, elifs, els } => {
                self.condition(cond);
                self.block(then);
                for (c, b) in elifs {
                    self.condition(c);
                    self.block(b);
                }
                if let Some(b) = els {
                    self.block(b);
                }
            }
            Stmt::While { cond, body } => {
                self.condition(cond);
                self.block(body);
            }
            Stmt::For { var, iter, body } => {
                let item = match iter {
                    Expr::Range { lo, hi } => {
                        self.value(lo, &NativeTy::I64);
                        self.value(hi, &NativeTy::I64);
                        Some(NativeTy::I64)
                    }
                    _ => match self.infer(iter) {
                        Some(NativeTy::Array(item, _) | NativeTy::Slice(item)) => Some(*item),
                        _ => None,
                    },
                };
                match item {
                    Some(ty) => drop(self.vars.insert(var.clone(), ty.to_ast())),
                    None => drop(self.vars.remove(var)),
                }
                self.block(body);
            }
            _ => {
                for part in parts(s) {
                    match part {
                        Part::Expr(e) => drop(self.expr(e, None)),
                        Part::Block(b) => self.block(b),
                    }
                }
            }
        }
    }

    fn condition(&self, e: &mut Expr) {
        self.value(e, &NativeTy::Bool);
    }

    /// `e` as a value of type `ty`.
    fn value(&self, e: &mut Expr, ty: &NativeTy) {
        if let (Expr::List(items), NativeTy::Array(item, _)) = (&mut *e, ty) {
            items.iter_mut().for_each(|e| self.value(e, item));
            return;
        }
        if let Some(from) = self.expr(e, Some(ty)) {
            coerce(e, &from, ty);
        }
    }

    /// The numbers inside `e`, whose own type does not matter.
    fn inside(&self, e: &mut Expr) {
        match e {
            Expr::Index { obj, index } => {
                self.inside(obj);
                self.value(index, &NativeTy::I64);
            }
            _ => children(e, &mut |c| drop(self.expr(c, None))),
        }
    }

    /// Rewrites `e`, which is wanted as `hint`, and gives its type if known.
    fn expr(&self, e: &mut Expr, hint: Option<&NativeTy>) -> Option<NativeTy> {
        match e {
            Expr::Int(n) => match hint {
                Some(t) if t.is_int() => {
                    *n = t.cut(*n);
                    Some(t.clone())
                }
                _ => Some(NativeTy::I64),
            },
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => match hint.filter(|t| t.is_int()) {
                Some(ty) => {
                    let ty = ty.clone();
                    coerce(e, &NativeTy::I64, &ty);
                    Some(ty)
                }
                None => Some(NativeTy::I64),
            },
            Expr::Float(x) => match hint {
                Some(NativeTy::F32) => {
                    *x = *x as f32 as f64;
                    Some(NativeTy::F32)
                }
                _ => Some(NativeTy::F64),
            },
            Expr::Unary { op, expr } => {
                let op = *op;
                let ty = self.expr(expr, hint)?;
                match op {
                    UnOp::Not => {
                        coerce(expr, &ty, &NativeTy::Bool);
                        return Some(NativeTy::Bool);
                    }
                    UnOp::Neg if ty.is_int() => *e = call(Op::Neg, &ty, take(expr), Expr::Int(0))?,
                    UnOp::BitNot if ty.is_int() => *e = call(Op::Not, &ty, take(expr), Expr::Int(0))?,
                    _ => {}
                }
                Some(ty)
            }
            Expr::Cast { expr, ty } => {
                let to = self.native(ty)?;
                let from = self.expr(expr, Some(&to));
                if let Some(from) = from.filter(|f| is_number(f) && is_number(&to)) {
                    let mut inner = take(expr);
                    coerce(&mut inner, &from, &to);
                    *e = inner;
                }
                Some(to)
            }
            Expr::Binary { .. } => self.binary(e, hint),
            Expr::IfElse { cond, then, els } => {
                let made = self.infer(then).zip(self.infer(els));
                self.condition(cond);
                let Some((made, other)) = made else {
                    self.expr(then, None);
                    self.expr(els, None);
                    return None;
                };
                let ty = NativeTy::either(made, &other, hint);
                self.value(then, &ty);
                self.value(els, &ty);
                Some(ty)
            }
            Expr::Call { .. } | Expr::NamedCall { .. } => self.call(e),
            Expr::Method { .. } => self.method(e),
            _ => {
                let ty = self.infer(e);
                self.inside(e);
                // A struct value from ordinary code can hold any number.
                let from_struct = |obj: &Expr| matches!(self.infer(obj), Some(NativeTy::Struct(_)));
                if matches!(&*e, Expr::Field { obj, .. } if from_struct(obj)) {
                    let narrow = |t: &&NativeTy| is_number(t) && !matches!(t, NativeTy::I64 | NativeTy::U64 | NativeTy::Bool);
                    if let Some(narrow) = ty.as_ref().filter(narrow) {
                        *e = call(Op::Adopt, narrow, take(e), Expr::Nil)?;
                    }
                }
                ty
            }
        }
    }

    fn binary(&self, e: &mut Expr, hint: Option<&NativeTy>) -> Option<NativeTy> {
        let (left, right) = {
            let Expr::Binary { lhs, rhs, .. } = &*e else { return None };
            (self.infer(lhs), self.infer(rhs))
        };
        let Expr::Binary { op, lhs, rhs } = e else { return None };
        let op = *op;
        if matches!(op, BinOp::And | BinOp::Or) {
            self.condition(lhs);
            self.condition(rhs);
            return Some(NativeTy::Bool);
        }
        let compares = matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
        let (Some(left), Some(right)) = (left.filter(is_number), right.filter(is_number)) else {
            let ty = self.infer(e);
            if let Expr::Binary { lhs, rhs, .. } = e {
                self.expr(lhs, None);
                self.expr(rhs, None);
            }
            return ty;
        };
        let mut wanted = NativeTy::promote(&left, &right);
        if let Some(h) = hint.filter(|h| !compares && (h.is_float() || h.is_int())) {
            wanted = NativeTy::promote(h, &wanted);
        }
        let left = self.expr(lhs, Some(&wanted))?;
        let right = self.expr(rhs, Some(&wanted))?;
        let ty = NativeTy::promote(&left, &right);
        coerce(lhs, &left, &ty);
        coerce(rhs, &right, &ty);
        let is_int = ty.is_int();
        let special = match op {
            BinOp::Lt if ty == NativeTy::U64 => Op::Lt,
            BinOp::Le if ty == NativeTy::U64 => Op::Le,
            BinOp::Gt if ty == NativeTy::U64 => Op::Gt,
            BinOp::Ge if ty == NativeTy::U64 => Op::Ge,
            _ if compares => return Some(NativeTy::Bool),
            BinOp::Add | BinOp::AddAssign => Op::Add,
            BinOp::Sub => Op::Sub,
            BinOp::Mul => Op::Mul,
            BinOp::Div => Op::Div,
            BinOp::FloorDiv => Op::FloorDiv,
            BinOp::Mod => Op::Mod,
            BinOp::Shl if is_int => Op::Shl,
            BinOp::Shr if is_int => Op::Shr,
            // `&`, `|` and `^` keep the width.
            _ => return Some(ty),
        };
        if ty == NativeTy::F64 && !matches!(special, Op::Div | Op::FloorDiv | Op::Mod) {
            return Some(ty);
        }
        *e = call(special, &ty, take(lhs), take(rhs))?;
        Some(if compares { NativeTy::Bool } else { ty })
    }

    fn call(&self, e: &mut Expr) -> Option<NativeTy> {
        let ty = self.infer(e);
        let name = match e {
            Expr::Call { callee, .. } | Expr::NamedCall { callee, .. } => match &**callee {
                Expr::Ident(n) => n.clone(),
                _ => String::new(),
            },
            _ => return None,
        };
        let is_known = self.machine.fns.contains_key(&name) || self.machine.cabi.get(&name).is_some();
        if let Expr::Call { args, .. } = e {
            if matches!(name.as_str(), "min" | "max") && !is_known && args.len() > 1 {
                return self.pick(e, name == "min");
            }
            // `min(a, b)` is a call with a list for the interpreters.
            if let [Expr::List(items)] = args.as_mut_slice() {
                if matches!(name.as_str(), "min" | "max") && !is_known && items.len() > 1 {
                    let items = std::mem::take(items);
                    *args = items;
                    return self.pick(e, name == "min");
                }
            }
            if name == "float" && args.len() == 1 && !is_known {
                let mut arg = take(&mut args[0]);
                self.value(&mut arg, &NativeTy::F64);
                *e = arg;
                return Some(NativeTy::F64);
            }
        }
        let field = |at: usize, name: Option<&str>| -> Option<NativeTy> {
            let s = self.machine.cabi.get(callee_name(&ty)?)?;
            let field = match name {
                Some(name) => s.fields.iter().find(|f| f.name == name)?,
                None => s.fields.get(at)?,
            };
            Some(NativeTy::from_ctype(&field.ty))
        };
        let signature = self.machine.fns.get(&name);
        let wanted = |at: usize, name: Option<&str>| match signature {
            Some((params, _)) => params.get(at).cloned(),
            None => field(at, name),
        };
        let argument = |arg: &mut Expr, ty: Option<NativeTy>| match ty.filter(|t| *t != NativeTy::Void) {
            Some(ty) => self.value(arg, &ty),
            None => drop(self.expr(arg, None)),
        };
        match e {
            Expr::Call { args, .. } => {
                args.iter_mut().enumerate().for_each(|(i, a)| argument(a, wanted(i, None)));
            }
            Expr::NamedCall { args, .. } => {
                args.iter_mut().enumerate().for_each(|(i, (n, a))| argument(a, wanted(i, Some(n))));
            }
            _ => {}
        }
        ty
    }

    /// `min(a, b, c)` of numbers.
    fn pick(&self, e: &mut Expr, least: bool) -> Option<NativeTy> {
        let ty = self.infer(e)?;
        let Expr::Call { args, .. } = e else { return None };
        *e = self.least_or_most(least, std::mem::take(args), &ty)?;
        Some(ty)
    }

    fn least_or_most(&self, least: bool, args: Vec<Expr>, ty: &NativeTy) -> Option<Expr> {
        let op = if least { Op::Min } else { Op::Max };
        let mut items = args.into_iter().map(|mut a| {
            self.value(&mut a, ty);
            a
        });
        let first = items.next()?;
        items.try_fold(first, |all, item| call(op, ty, all, item))
    }

    fn method(&self, e: &mut Expr) -> Option<NativeTy> {
        let ty = self.infer(e);
        let Expr::Method { obj, name, args } = e else { return None };
        let of = match self.infer(obj) {
            Some(NativeTy::Struct(of)) => Some((of, false)),
            Some(NativeTy::Ptr(Some(to))) => match *to {
                NativeTy::Struct(of) => Some((of, true)),
                _ => None,
            },
            _ => None,
        };
        if let Some((of, is_pointer)) = of {
            let function = by_address(&of, name);
            if let Some((params, _)) = self.machine.fns.get(&function) {
                for (a, ty) in args.iter_mut().zip(&params[1..]) {
                    self.value(a, ty);
                }
                self.inside(obj);
                if is_pointer {
                    let mut all = vec![take(obj)];
                    all.append(args);
                    *e = Expr::Call { callee: Box::new(Expr::Ident(function)), args: all };
                }
                return ty;
            }
        }
        if let Expr::Ident(module) = &**obj {
            if module == "math" {
                let Some(ty) = ty else {
                    args.iter_mut().for_each(|a| drop(self.expr(a, None)));
                    return None;
                };
                // A literal takes the type; the rest is computed as `f64` and
                // rounded, which the functions of `f32` give too.
                if matches!(name.as_str(), "min" | "max") && args.len() > 1 {
                    *e = self.least_or_most(name == "min", std::mem::take(args), &ty)?;
                    return Some(ty);
                }
                let wanted = if ty.is_int() { ty.clone() } else { NativeTy::F64 };
                args.iter_mut().for_each(|a| self.value(a, &wanted));
                if ty.is_int() && name == "abs" {
                    *e = call(Op::Abs, &ty, take(&mut args[0]), Expr::Int(0))?;
                    return Some(ty);
                }
                if ty != NativeTy::Bool && !args.is_empty() {
                    *e = call(Op::Adopt, &ty, take(e), Expr::Nil)?;
                }
                return Some(ty);
            }
            // `mem.write_u32(p, x)`: the last argument has the type of the name.
            if let Some(stored) = name.rsplit('_').next().and_then(|n| self.native(&Type::Named(n.into()))) {
                if name.contains("write_") && is_number(&stored) {
                    if let Some((last, rest)) = args.split_last_mut() {
                        rest.iter_mut().for_each(|a| drop(self.expr(a, None)));
                        self.value(last, &stored);
                        return ty;
                    }
                }
            }
        } else {
            self.inside(obj);
        }
        args.iter_mut().for_each(|a| drop(self.expr(a, None)));
        ty
    }

    /// The type of `e` before it is wanted as another one.
    fn infer(&self, e: &Expr) -> Option<NativeTy> {
        match e {
            Expr::Int(_) | Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => Some(NativeTy::I64),
            Expr::Float(_) => Some(NativeTy::F64),
            Expr::Bool(_) => Some(NativeTy::Bool),
            Expr::Cast { ty, .. } => self.native(ty),
            Expr::SelfExpr => self.native(self.vars.get("self")?),
            Expr::Ident(n) => self.native(self.vars.get(n).or_else(|| self.machine.statics.get(n))?),
            Expr::Deref(_) | Expr::Field { .. } | Expr::Index { .. } => {
                let access = crate::cabi::resolve_value(e, &self.machine.cabi, &self.vars).ok()??;
                Some(NativeTy::from_ctype(&access.ty))
            }
            Expr::Unary { op: UnOp::Not, .. } => Some(NativeTy::Bool),
            Expr::Unary { expr, .. } => self.infer(expr),
            Expr::Binary { op, lhs, rhs } => match op {
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or => {
                    Some(NativeTy::Bool)
                }
                _ => Some(NativeTy::promote(&self.infer(lhs)?, &self.infer(rhs)?)),
            },
            Expr::IfElse { then, els, .. } => Some(NativeTy::either(self.infer(then)?, &self.infer(els)?, None)),
            Expr::Call { callee, args } => self.infer_call(callee, args),
            Expr::NamedCall { callee, .. } => self.infer_call(callee, &[]),
            Expr::Method { obj, name, args } => match &**obj {
                Expr::Ident(m) if m == "math" => math_result(name, args, |a| self.infer(a)),
                Expr::Ident(m) if !self.vars.contains_key(m) => module_result(m, name),
                obj => {
                    let of = match self.infer(obj)? {
                        NativeTy::Struct(of) => of,
                        NativeTy::Ptr(Some(to)) => match *to {
                            NativeTy::Struct(of) => of,
                            _ => return None,
                        },
                        _ => return None,
                    };
                    let (_, ret) = self.machine.fns.get(&by_address(&of, name))?;
                    Some(ret.clone()).filter(|t| *t != NativeTy::Void)
                }
            },
            _ => None,
        }
    }

    fn infer_call(&self, callee: &Expr, args: &[Expr]) -> Option<NativeTy> {
        let Expr::Ident(n) = callee else { return None };
        if self.machine.cabi.get(n).is_some() {
            return Some(NativeTy::Struct(n.clone()));
        }
        if let Some((_, ret)) = self.machine.fns.get(n) {
            return Some(ret.clone()).filter(|t| *t != NativeTy::Void);
        }
        match n.as_str() {
            "len" | "int" => Some(NativeTy::I64),
            "float" => Some(NativeTy::F64),
            "likely" | "unlikely" => Some(NativeTy::Bool),
            "min" | "max" => {
                let args = match args {
                    [Expr::List(items)] => items,
                    _ => args,
                };
                Some(NativeTy::pick(&args.iter().map(|a| self.infer(a)).collect::<Option<Vec<_>>>()?))
            }
            _ => None,
        }
    }
}

fn callee_name(ty: &Option<NativeTy>) -> Option<&str> {
    match ty {
        Some(NativeTy::Struct(name)) => Some(name),
        _ => None,
    }
}
