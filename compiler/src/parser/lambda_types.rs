//! Types in a function without a name, as in `fn(x: int) -> str = f"{x}"`.
//! They become variables with a type, which are checked like any other.
use super::*;

/// The variable that holds what such a function returns.
pub(crate) const RESULT: &str = "__lm_result";

pub(super) fn add(body: &mut Vec<Stmt>, params: Vec<(String, Type)>, result: Option<Type>) {
    if let Some(ty) = result {
        returns(body, &ty);
    }
    let checked = params.into_iter().map(|(name, ty)| Stmt::Let {
        value: Expr::Ident(name.clone()),
        name,
        mutable: true,
        ty,
    });
    body.splice(0..0, checked);
}

fn returns(block: &mut Vec<Stmt>, ty: &Type) {
    let mut out = Vec::with_capacity(block.len() + 1);
    for mut s in block.drain(..) {
        match &mut s {
            Stmt::Return(value) => {
                let value = value.take().unwrap_or(Expr::Nil);
                out.push(Stmt::Let { name: RESULT.into(), mutable: true, ty: ty.clone(), value });
                s = Stmt::Return(Some(Expr::Ident(RESULT.into())));
            }
            Stmt::If { then, elifs, els, .. } => {
                returns(then, ty);
                elifs.iter_mut().for_each(|(_, b)| returns(b, ty));
                els.iter_mut().for_each(|b| returns(b, ty));
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } | Stmt::Unsafe(body) => returns(body, ty),
            Stmt::Try { body, catch_body, .. } => {
                returns(body, ty);
                returns(catch_body, ty);
            }
            _ => {}
        }
        out.push(s);
    }
    *block = out;
}
