//! Rewriting enum constructors and matches.

use super::*;

impl super::Parser {
    /// Whether `case name:` compares with a constant, and does not bind a new
    /// name: `name` is a `const` of this file or is written in capitals, as
    /// constants of other files are.
    pub(super) fn is_constant(&self, name: &str) -> bool {
        let is_upper = name.len() > 1
            && name.starts_with(|c: char| c.is_ascii_uppercase())
            && name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        is_upper
            || self
                .toks
                .windows(2)
                .any(|t| t[0].tok == Tok::Const && matches!(&t[1].tok, Tok::Ident(n) if n == name))
    }
}

impl super::Parser {
    /// Whether the payload pattern here is a value to compare with, as in
    /// `case Token.Sign("("):`, and not the name of a new variable.
    pub(super) fn at_payload_value(&self) -> bool {
        match self.peek() {
            Tok::Ident(name) => {
                self.is_constant(name) || self.toks.get(self.pos + 1).is_some_and(|t| t.tok == Tok::Dot)
            }
            Tok::Str(_) | Tok::Int(_) | Tok::Float(_) | Tok::True | Tok::False | Tok::Nil | Tok::Minus => true,
            _ => false,
        }
    }
}

pub(super) fn expr_to_type_syntax(e: &Expr) -> PResult<Type> {
    match e {
        Expr::Ident(s) => Ok(Type::Named(s.clone())),
        Expr::Nil => Ok(Type::Nil),
        Expr::Deref(inner) => Ok(Type::Ptr(Box::new(expr_to_type_syntax(inner)?))),
        Expr::Index { obj, index } => {
            if let Expr::Ident(n) = obj.as_ref() {
                Ok(Type::Generic(n.clone(), vec![expr_to_type_syntax(index)?]))
            } else {
                Err("invalid generic type argument".into())
            }
        }
        Expr::TypeApp { callee, type_args } => {
            if let Expr::Ident(n) = callee.as_ref() {
                Ok(Type::Generic(n.clone(), type_args.clone()))
            } else {
                Err("invalid generic type argument".into())
            }
        }
        Expr::List(xs) if xs.len() == 1 => {
            Ok(Type::Slice(Box::new(expr_to_type_syntax(&xs[0])?)))
        }
        _ => Err("expected type argument in `[...]`".into()),
    }
}

#[derive(Clone)]
pub(super) struct EnumVariantInfo {
    pub(super) name: String,
    pub(super) arity: usize,
}

#[derive(Clone)]
pub(super) struct EnumInfo {
    pub(super) variants: Vec<EnumVariantInfo>,
    pub(super) has_payload: bool,
}

pub(super) type EnumMap = std::collections::HashMap<String, EnumInfo>;

// Rewrite NAME.Variant field access into the discriminant string "NAME.Variant"
// across an item. A NAME.field where NAME is a known enum but field is not a
// variant is a typo: the first such is recorded in `err`.
pub(super) fn rewrite_enum_item(item: &mut Item, enums: &EnumMap, err: &mut Option<String>) {
    match item {
        Item::Fn(f) => rewrite_enum_block(&mut f.body, enums, err),
        Item::Struct(s) => {
            for d in s.fields.iter_mut().filter_map(|f| f.default.as_mut()) {
                rewrite_enum_expr(d, enums, err);
            }
            for m in s.methods.iter_mut() {
                rewrite_enum_block(&mut m.body, enums, err);
            }
        }
        Item::Trait(t) => {
            for m in t.methods.iter_mut() {
                if let Some(body) = &mut m.default_body {
                    rewrite_enum_block(body, enums, err);
                }
            }
        }
        Item::Const { value, .. } | Item::Static { value, .. } => {
            rewrite_enum_expr(value, enums, err)
        }
        Item::Stmt(s) => rewrite_enum_stmt(s, enums, err),
        Item::Enum(_) | Item::TypeAlias { .. } | Item::ExternBlock(_) | Item::Import(_) => {}
    }
}

pub(super) fn rewrite_enum_block(body: &mut [Stmt], enums: &EnumMap, err: &mut Option<String>) {
    for s in body.iter_mut() {
        rewrite_enum_stmt(s, enums, err);
    }
}

pub(super) fn rewrite_enum_stmt(s: &mut Stmt, enums: &EnumMap, err: &mut Option<String>) {
    match s {
        Stmt::Let { value, .. } => rewrite_enum_expr(value, enums, err),
        Stmt::Assign { target, value } => {
            rewrite_enum_expr(target, enums, err);
            rewrite_enum_expr(value, enums, err);
        }
        Stmt::DerefAssign { ptr, value } => {
            rewrite_enum_expr(ptr, enums, err);
            rewrite_enum_expr(value, enums, err);
        }
        Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Yield(Some(e)) => {
            rewrite_enum_expr(e, enums, err);
        }
        Stmt::Return(None) | Stmt::Yield(None) => {}
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            rewrite_enum_expr(cond, enums, err);
            rewrite_enum_block(then, enums, err);
            for (c, b) in elifs.iter_mut() {
                rewrite_enum_expr(c, enums, err);
                rewrite_enum_block(b, enums, err);
            }
            if let Some(b) = els {
                rewrite_enum_block(b, enums, err);
            }
        }
        Stmt::While { cond, body } => {
            rewrite_enum_expr(cond, enums, err);
            rewrite_enum_block(body, enums, err);
        }
        Stmt::For { iter, body, .. } => {
            rewrite_enum_expr(iter, enums, err);
            rewrite_enum_block(body, enums, err);
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            rewrite_enum_block(body, enums, err);
            rewrite_enum_block(catch_body, enums, err);
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            rewrite_enum_block(body, enums, err)
        }
        Stmt::Raise(e) => rewrite_enum_expr(e, enums, err),
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
    }
}

pub(super) fn rewrite_enum_expr(e: &mut Expr, enums: &EnumMap, err: &mut Option<String>) {
    // Validate local `NAME.Variant[(args...)]` uses without lowering yet
    // (`typecheck::lower_enums` lowers all enums after `imports` and `mono`).
    if let Expr::Call { callee, args } = e {
        if matches!(callee.as_ref(), Expr::Ident(s) if s == "#enum_is") {
            if let Some(subj) = args.first_mut() {
                rewrite_enum_expr(subj, enums, err);
            }
            return;
        }
    }
    if let Expr::Method { obj, name, args } = e {
        let base_en = match obj.as_ref() {
            Expr::Ident(en) => Some(en.as_str()),
            Expr::Index { obj: inner, .. } => match inner.as_ref() {
                Expr::Ident(en) => Some(en.as_str()),
                _ => None,
            },
            Expr::TypeApp { callee, .. } => match callee.as_ref() {
                Expr::Ident(en) => Some(en.as_str()),
                _ => None,
            },
            _ => None,
        };
        if let Some(en) = base_en {
            if let Some(info) = enums.get(en).cloned() {
                for a in args.iter_mut() {
                    rewrite_enum_expr(a, enums, err);
                }
                if let Some(vinfo) = info.variants.iter().find(|v| v.name == *name) {
                    if !info.has_payload {
                        if !args.is_empty() && err.is_none() {
                            *err = Some(format!("enum variant {en}.{name} takes no payload arguments"));
                        }
                        return;
                    }
                    if args.len() != vinfo.arity && err.is_none() {
                        *err = Some(format!(
                            "{en}.{name} expects {} payload argument(s), got {}",
                            vinfo.arity,
                            args.len()
                        ));
                    }
                    return;
                }
                if err.is_none() {
                    *err = Some(format!("{en} has no variant {name}"));
                }
                return;
            }
        }
    }
    if let Expr::Field { obj, name } = e {
        let base_en = match obj.as_ref() {
            Expr::Ident(en) => Some(en.as_str()),
            Expr::Index { obj: inner, .. } => match inner.as_ref() {
                Expr::Ident(en) => Some(en.as_str()),
                _ => None,
            },
            Expr::TypeApp { callee, .. } => match callee.as_ref() {
                Expr::Ident(en) => Some(en.as_str()),
                _ => None,
            },
            _ => None,
        };
        if let Some(en) = base_en {
            if let Some(info) = enums.get(en) {
                if let Some(vinfo) = info.variants.iter().find(|v| v.name == *name) {
                    if info.has_payload && vinfo.arity > 0 && err.is_none() {
                        *err = Some(format!(
                            "{en}.{name} requires {} payload argument(s)",
                            vinfo.arity
                        ));
                    }
                    return;
                }
                if err.is_none() {
                    *err = Some(format!("{en} has no variant {name}"));
                }
                return;
            }
        }
    }
    match e {
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. } => rewrite_enum_expr(expr, enums, err),
        Expr::TypeApp { callee, .. } => rewrite_enum_expr(callee, enums, err),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs.iter_mut() {
                rewrite_enum_expr(a, enums, err);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            rewrite_enum_expr(lhs, enums, err);
            rewrite_enum_expr(rhs, enums, err);
        }
        Expr::Call { callee, args } => {
            rewrite_enum_expr(callee, enums, err);
            for a in args.iter_mut() {
                rewrite_enum_expr(a, enums, err);
            }
        }
        Expr::NamedCall { callee, args } => {
            rewrite_enum_expr(callee, enums, err);
            for (_, a) in args.iter_mut() {
                rewrite_enum_expr(a, enums, err);
            }
        }
        Expr::Method { obj, args, .. } => {
            rewrite_enum_expr(obj, enums, err);
            for a in args.iter_mut() {
                rewrite_enum_expr(a, enums, err);
            }
        }
        Expr::Field { obj, .. } => rewrite_enum_expr(obj, enums, err),
        Expr::Index { obj, index } => {
            rewrite_enum_expr(obj, enums, err);
            rewrite_enum_expr(index, enums, err);
        }
        Expr::Slice { obj, lo, hi } => {
            rewrite_enum_expr(obj, enums, err);
            if let Some(lo) = lo {
                rewrite_enum_expr(lo, enums, err);
            }
            if let Some(hi) = hi {
                rewrite_enum_expr(hi, enums, err);
            }
        }
        Expr::List(xs) => {
            for x in xs.iter_mut() {
                rewrite_enum_expr(x, enums, err);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs.iter_mut() {
                rewrite_enum_expr(k, enums, err);
                rewrite_enum_expr(v, enums, err);
            }
        }
        Expr::Range { lo, hi } => {
            rewrite_enum_expr(lo, enums, err);
            rewrite_enum_expr(hi, enums, err);
        }
        Expr::IfElse { cond, then, els } => {
            rewrite_enum_expr(cond, enums, err);
            rewrite_enum_expr(then, enums, err);
            rewrite_enum_expr(els, enums, err);
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            rewrite_enum_expr(elem, enums, err);
            rewrite_enum_expr(iter, enums, err);
            if let Some(c) = cond {
                rewrite_enum_expr(c, enums, err);
            }
        }
        Expr::Lambda { body, .. } => rewrite_enum_block(body, enums, err),
        Expr::FStr(parts) => {
            for p in parts.iter_mut() {
                if let FStrPart::Expr(pe) = p {
                    rewrite_enum_expr(pe, enums, err);
                }
            }
        }
        _ => {}
    }
}
