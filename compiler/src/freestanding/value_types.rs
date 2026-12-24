//! The type of an expression in a freestanding program. A value travels as 64
//! bits, so its type decides how to compare, divide, print and index it.

use super::*;

fn named(name: &str) -> Type {
    Type::Named(name.into())
}

fn is_named(ty: &Type, names: &[&str]) -> bool {
    matches!(ty, Type::Named(t) if names.contains(&t.as_str()))
}

/// `Some(true)` for f64, `Some(false)` for f32, `None` for every other type.
pub(super) fn float_type(ty: &Type) -> Option<bool> {
    match ty {
        Type::Named(t) if t == "f32" => Some(false),
        Type::Named(t) if t == "f64" || t == "float" => Some(true),
        _ => None,
    }
}

pub(super) fn is_unsigned(ty: &Type) -> bool {
    is_named(ty, &["u8", "u16", "u32", "u64", "usize", "ptr"]) || matches!(ty, Type::Ptr(_) | Type::FnPtr { .. })
}

fn is_integer(ty: &Type) -> bool {
    is_named(
        ty,
        &["int", "i8", "i16", "i32", "i64", "isize", "u8", "u16", "u32", "u64", "usize"],
    )
}

impl Ctx<'_> {
    /// The type of `e`, or `None` where nothing in the program says it.
    pub(super) fn value_type(&self, e: &Expr) -> Option<Type> {
        match e {
            Expr::Int(_) => Some(named("i64")),
            Expr::Bool(_) => Some(named("bool")),
            Expr::Float(_) => Some(named("f64")),
            Expr::ByteStr(_) => Some(Type::Ptr(Box::new(named("u8")))),
            Expr::Utf16Str(_) => Some(Type::Ptr(Box::new(named("u16")))),
            Expr::Cast { ty, .. } => Some(ty.clone()),
            Expr::SelfExpr => self.var_types.get("self").cloned(),
            Expr::Ident(name) => match self.var_types.get(name) {
                Some(ty) => Some(ty.clone()),
                None if self.locals.contains_key(name) => Some(named("i64")),
                None if self.fns.contains_key(name) => self.value_type(&Expr::AddrOf(Box::new(e.clone()))),
                None => None,
            },
            Expr::AddrOf(of) => match &**of {
                Expr::Ident(f) if !self.var_types.contains_key(f) && self.fns.contains_key(f) => {
                    let def = self.fns[f];
                    Some(Type::FnPtr {
                        abi: None,
                        params: def.params.iter().map(|p| p.ty.clone()).collect(),
                        ret: Box::new(def.ret.clone()),
                    })
                }
                of => Some(Type::Ptr(Box::new(self.value_type(of)?))),
            },
            Expr::Deref(of) => self.item_type(of),
            Expr::Index { obj, .. } => self.item_type(obj),
            Expr::Field { obj, name } => {
                let of = match self.value_type(obj)? {
                    Type::Ptr(of) => *of,
                    ty => ty,
                };
                let Type::Named(s) = of else { return None };
                let st = self.cabi.get(&s)?;
                let field = st.fields.iter().chain(&st.promoted_fields).find(|f| f.name == *name)?;
                Some(field.declared.clone())
            }
            Expr::Unary { op: UnOp::Not, .. } => Some(named("bool")),
            Expr::Unary { expr, .. } => self.value_type(expr),
            Expr::IfElse { then, els, .. } => {
                self.value_type(then).filter(|t| !is_integer(t)).or_else(|| self.value_type(els))
            }
            Expr::Binary { op, lhs, rhs } => self.operation_type(op, lhs, rhs),
            Expr::Call { callee, .. } => {
                let Expr::Ident(name) = &**callee else { return None };
                if let Some(Type::FnPtr { ret, .. }) = self.var_types.get(name) {
                    return Some((**ret).clone());
                }
                let ret = match self.fns.get(name) {
                    Some(f) => &f.ret,
                    None => match self.externs.get(name) {
                        Some((ef, ..)) => &ef.ret,
                        None => return self.cabi.get(name).map(|_| named(name)),
                    },
                };
                Some(ret.clone())
            }
            Expr::Method { obj, name, .. } => {
                let of = match self.value_type(obj)? {
                    Type::Ptr(of) => *of,
                    ty => ty,
                };
                let Type::Named(s) = of else { return None };
                Some(self.methods.get(&(s, name.clone()))?.ret.clone())
            }
            _ => None,
        }
    }

    fn item_type(&self, of: &Expr) -> Option<Type> {
        match self.value_type(of)? {
            Type::Ptr(item) | Type::Slice(item) | Type::Array(item, _) => Some(*item),
            _ => None,
        }
    }

    fn operation_type(&self, op: &BinOp, lhs: &Expr, rhs: &Expr) -> Option<Type> {
        use BinOp::*;
        if matches!(op, Shl | Shr) {
            return self.value_type(lhs);
        }
        if !matches!(op, Add | Sub | Mul | Div | Mod | BitAnd | BitOr | BitXor) {
            return Some(named("bool"));
        }
        let (a, b) = (self.value_type(lhs), self.value_type(rhs));
        // A literal takes the size of the other side.
        let f32_with_literal = |a: &Option<Type>, b: &Expr| {
            matches!(b, Expr::Float(_)) && a.as_ref().is_some_and(|t| float_type(t) == Some(false))
        };
        if f32_with_literal(&a, rhs) || f32_with_literal(&b, lhs) {
            return Some(named("f32"));
        }
        let either = |is: &dyn Fn(&Type) -> bool| [&a, &b].into_iter().flatten().any(is);
        if either(&|t| float_type(t) == Some(true)) {
            return Some(named("f64"));
        }
        if either(&|t| float_type(t).is_some()) {
            return Some(named("f32"));
        }
        if either(&is_unsigned) {
            return Some(named("u64"));
        }
        a.or(b)
    }

    /// The type that `let x = value` gives to `x`. A small integer becomes a
    /// 64-bit one, which holds it exactly.
    pub(super) fn let_type(&self, value: &Expr) -> Type {
        let ty = self.value_type(value);
        let keeps = |t: &Type| {
            !is_integer(t) && !matches!(t, Type::Unknown | Type::Nil) && !is_named(t, &["bool"])
                || is_named(t, &["u64", "usize"])
        };
        ty.filter(keeps).unwrap_or(Type::Unknown)
    }

    /// Whether `e` is known to be an integer, not the bits of something else.
    pub(super) fn is_integer_expr(&self, e: &Expr) -> bool {
        self.value_type(e).is_some_and(|t| is_integer(&t))
    }
}
