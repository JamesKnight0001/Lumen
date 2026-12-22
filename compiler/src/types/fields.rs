//! Which struct fields always hold a float.

use super::*;

/// One write to a struct field: a constructor argument (`None` when the
/// constructor leaves the field out, so it starts as `nil`), or `x.f = v`.
pub(super) struct FieldWrite<'a> {
    pub(super) field: String,
    pub(super) value: Option<&'a Expr>,
    pub(super) func: String,
}

/// Field names that every declaration types as a float. Fields of `repr(C)`,
/// packed, union and generic structs, and every enum payload field, are
/// excluded: their values are not built by the constructors scanned below.
pub(super) fn float_field_seed(prog: &Program) -> HashSet<String> {
    let mut all_float: HashMap<String, bool> = HashMap::new();
    let mut note = |name: &str, float: bool| {
        let e = all_float.entry(name.to_string()).or_insert(true);
        *e = *e && float;
    };
    for item in prog {
        match item {
            Item::Struct(s) => {
                let plain = !s.repr_c && !s.packed && !s.is_union && s.type_params.is_empty();
                for f in &s.fields {
                    note(&f.name, plain && f.bit_width.is_none() && decl_num(&f.ty) == DeclNum::Float);
                }
            }
            Item::Enum(e) => {
                for v in &e.variants {
                    for f in &v.fields {
                        note(&f.name, false);
                    }
                }
            }
            _ => {}
        }
    }
    all_float.into_iter().filter(|(_, ok)| *ok).map(|(n, _)| n).collect()
}

/// Every write to a struct field in the program, in every body: functions,
/// methods, trait default methods, top-level statements and initializers.
pub(super) fn collect_field_writes<'a>(
    prog: &'a Program,
    structs: &HashMap<&'a str, &'a crate::ast::StructDef>,
) -> Vec<FieldWrite<'a>> {
    let mut out = Vec::new();
    for item in prog {
        match item {
            Item::Fn(f) => fw_stmts(&f.body, &f.name, structs, &mut out),
            Item::Struct(s) => {
                for m in &s.methods {
                    fw_stmts(&m.body, UNTRACKED, structs, &mut out);
                }
            }
            Item::Trait(t) => {
                for m in &t.methods {
                    if let Some(b) = &m.default_body {
                        fw_stmts(b, UNTRACKED, structs, &mut out);
                    }
                }
            }
            Item::Stmt(st) => fw_stmt(st, UNTRACKED, structs, &mut out),
            Item::Const { value, .. } | Item::Static { value, .. } => {
                fw_expr(value, UNTRACKED, structs, &mut out)
            }
            Item::Enum(_)
            | Item::TypeAlias { .. }
            | Item::ExternBlock(_)
            | Item::Import(_) => {}
        }
    }
    out
}

pub(super) type StructDefs<'a> = HashMap<&'a str, &'a crate::ast::StructDef>;

pub(super) fn fw_stmts<'a>(body: &'a [Stmt], func: &str, sd: &StructDefs<'a>, out: &mut Vec<FieldWrite<'a>>) {
    for st in body {
        fw_stmt(st, func, sd, out);
    }
}

pub(super) fn fw_stmt<'a>(st: &'a Stmt, func: &str, sd: &StructDefs<'a>, out: &mut Vec<FieldWrite<'a>>) {
    match st {
        Stmt::Let { value, .. } | Stmt::ExprStmt(value) | Stmt::Raise(value) => {
            fw_expr(value, func, sd, out)
        }
        Stmt::Return(v) | Stmt::Yield(v) => {
            if let Some(v) = v {
                fw_expr(v, func, sd, out);
            }
        }
        Stmt::Assign { target, value } => {
            if let Expr::Field { name, .. } = target {
                out.push(FieldWrite {
                    field: name.clone(),
                    value: Some(value),
                    func: func.to_string(),
                });
            }
            fw_expr(target, func, sd, out);
            fw_expr(value, func, sd, out);
        }
        Stmt::DerefAssign { ptr, value } => {
            fw_expr(ptr, func, sd, out);
            fw_expr(value, func, sd, out);
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            fw_expr(cond, func, sd, out);
            fw_stmts(then, func, sd, out);
            for (c, b) in elifs {
                fw_expr(c, func, sd, out);
                fw_stmts(b, func, sd, out);
            }
            if let Some(b) = els {
                fw_stmts(b, func, sd, out);
            }
        }
        Stmt::While { cond, body } => {
            fw_expr(cond, func, sd, out);
            fw_stmts(body, func, sd, out);
        }
        Stmt::For { iter, body, .. } => {
            fw_expr(iter, func, sd, out);
            fw_stmts(body, func, sd, out);
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            fw_stmts(body, func, sd, out);
            fw_stmts(catch_body, func, sd, out);
        }
        Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => fw_stmts(b, func, sd, out),
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
    }
}

/// Record that every field of struct `s` may receive an unseen value.
pub(super) fn fw_all_unknown<'a>(s: &crate::ast::StructDef, func: &str, out: &mut Vec<FieldWrite<'a>>) {
    for f in &s.fields {
        out.push(FieldWrite {
            field: f.name.clone(),
            value: None,
            func: func.to_string(),
        });
    }
}

// Exhaustive on purpose: a new expression kind must decide here whether it
// can construct a struct, or a field could be proven float unsoundly.
pub(super) fn fw_expr<'a>(e: &'a Expr, func: &str, sd: &StructDefs<'a>, out: &mut Vec<FieldWrite<'a>>) {
    let is_type = |x: &Expr| matches!(x, Expr::Ident(n) if sd.contains_key(n.as_str()));
    match e {
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Str(_)
        | Expr::ByteStr(_)
        | Expr::Utf16Str(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Zeroed
        | Expr::SelfExpr
        | Expr::SizeOf(_)
        | Expr::AlignOf(_)
        | Expr::OffsetOf { .. } => {}
        // A struct name used as a value could construct it out of sight.
        Expr::Ident(n) => {
            if let Some(s) = sd.get(n.as_str()) {
                fw_all_unknown(s, func, out);
            }
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(x) = p {
                    fw_expr(x, func, sd, out);
                }
            }
        }
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Await(expr)
        | Expr::Cast { expr, .. } => fw_expr(expr, func, sd, out),
        Expr::InlineAsm { inputs, .. } => {
            for x in inputs {
                fw_expr(x, func, sd, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            fw_expr(lhs, func, sd, out);
            fw_expr(rhs, func, sd, out);
        }
        Expr::Call { callee, args } => {
            match &**callee {
                Expr::Ident(n) if sd.contains_key(n.as_str()) => {
                    for (i, f) in sd[n.as_str()].fields.iter().enumerate() {
                        out.push(FieldWrite {
                            field: f.name.clone(),
                            value: args.get(i),
                            func: func.to_string(),
                        });
                    }
                }
                other => fw_expr(other, func, sd, out),
            }
            for a in args {
                fw_expr(a, func, sd, out);
            }
        }
        Expr::NamedCall { callee, args } => {
            match &**callee {
                Expr::Ident(n) if sd.contains_key(n.as_str()) => {
                    for f in &sd[n.as_str()].fields {
                        out.push(FieldWrite {
                            field: f.name.clone(),
                            value: args.iter().find(|(k, _)| k == &f.name).map(|(_, v)| v),
                            func: func.to_string(),
                        });
                    }
                }
                other => fw_expr(other, func, sd, out),
            }
            for (_, a) in args {
                fw_expr(a, func, sd, out);
            }
        }
        // `S[T](...)` and other type applications: unproven construction.
        Expr::TypeApp { callee, .. } => fw_expr(callee, func, sd, out),
        // `S.x` and `S.m(...)` name static members, not a construction.
        Expr::Field { obj, .. } => {
            if !is_type(obj) {
                fw_expr(obj, func, sd, out);
            }
        }
        Expr::Method { obj, args, .. } => {
            if !is_type(obj) {
                fw_expr(obj, func, sd, out);
            }
            for a in args {
                fw_expr(a, func, sd, out);
            }
        }
        Expr::List(xs) => {
            for x in xs {
                fw_expr(x, func, sd, out);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                fw_expr(k, func, sd, out);
                fw_expr(v, func, sd, out);
            }
        }
        Expr::Range { lo, hi } => {
            fw_expr(lo, func, sd, out);
            fw_expr(hi, func, sd, out);
        }
        Expr::IfElse { cond, then, els } => {
            fw_expr(cond, func, sd, out);
            fw_expr(then, func, sd, out);
            fw_expr(els, func, sd, out);
        }
        // The comprehension variable may shadow a float local of `func`.
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            fw_expr(iter, func, sd, out);
            fw_expr(elem, UNTRACKED, sd, out);
            if let Some(c) = cond {
                fw_expr(c, UNTRACKED, sd, out);
            }
        }
        Expr::Index { obj, index } => {
            fw_expr(obj, func, sd, out);
            fw_expr(index, func, sd, out);
        }
        Expr::Slice { obj, lo, hi } => {
            fw_expr(obj, func, sd, out);
            if let Some(x) = lo {
                fw_expr(x, func, sd, out);
            }
            if let Some(x) = hi {
                fw_expr(x, func, sd, out);
            }
        }
        Expr::Lambda { body, .. } => fw_stmts(body, UNTRACKED, sd, out),
        Expr::Closure { captures, .. } => {
            for x in captures {
                fw_expr(x, func, sd, out);
            }
        }
    }
}
