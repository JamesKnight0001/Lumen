//! `b"..."` and `u"..."`: pointers to bytes and to UTF-16 units that end with a
//! zero, for systems code and C functions. They are not text.

use crate::ast::{BinOp, Expr, FStrPart, Stmt};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// The address of the units of a literal, for the VM and the interpreter. A
/// program can keep it anywhere, so the memory is never freed. Equal literals
/// share it.
pub(crate) fn address(units: &[u16], width: usize) -> i64 {
    static POOL: Mutex<BTreeMap<(Vec<u16>, usize), usize>> = Mutex::new(BTreeMap::new());
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let at = *pool.entry((units.to_vec(), width)).or_insert_with(|| {
        let ended = units.iter().copied().chain([0]);
        if width == 1 {
            Box::leak(ended.map(|b| b as u8).collect::<Box<[u8]>>()).as_ptr() as usize
        } else {
            Box::leak(ended.collect::<Box<[u16]>>()).as_ptr() as usize
        }
    });
    at as i64
}

pub(crate) fn address_of_bytes(bytes: &[u8]) -> i64 {
    address(&bytes.iter().map(|b| u16::from(*b)).collect::<Vec<_>>(), 1)
}

pub(crate) const USED_AS_TEXT: &str = "b\"...\" and u\"...\" are pointers to memory, not text; drop the `b` or `u` for text";

fn is_bytes(e: &Expr) -> bool {
    matches!(e, Expr::ByteStr(_) | Expr::Utf16Str(_))
}

/// Whether `e` uses a `b"..."` in it as text. `is_builtin` says whether a callee
/// is a builtin function.
pub(crate) fn used_as_text(e: &Expr, is_builtin: impl Fn(&Expr) -> bool) -> bool {
    let is_text = |e: &Expr| matches!(e, Expr::Str(_) | Expr::FStr(_) | Expr::ByteStr(_) | Expr::Utf16Str(_));
    match e {
        Expr::Method { obj, .. } | Expr::Slice { obj, .. } => is_bytes(obj),
        Expr::Call { callee, args } => {
            args.iter().any(is_bytes) && is_builtin(callee) && !matches!(&**callee, Expr::Ident(n) if n == "type")
        }
        Expr::ListComp { iter, .. } => is_bytes(iter),
        Expr::FStr(parts) => parts.iter().any(|p| matches!(p, FStrPart::Expr(e) if is_bytes(e))),
        Expr::Binary { op: BinOp::In | BinOp::NotIn, rhs, .. } => is_bytes(rhs),
        Expr::Binary { op: BinOp::And | BinOp::Or | BinOp::Coalesce, .. } => false,
        Expr::Binary { op, lhs, rhs } => {
            let two_pointers = is_bytes(lhs) && is_bytes(rhs) && matches!(op, BinOp::Eq | BinOp::Ne);
            (is_bytes(lhs) || is_bytes(rhs)) && is_text(lhs) && is_text(rhs) && !two_pointers
        }
        _ => false,
    }
}

pub(crate) fn loops_over_bytes(s: &Stmt) -> bool {
    matches!(s, Stmt::For { iter, .. } if is_bytes(iter))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_byte_literal_used_as_text_says_to_drop_the_b() {
        let check = |body: &str| {
            let source = format!("fn f(p):\n    {body}\n");
            crate::compile(&source, std::path::Path::new("."), false).map(drop).map_err(|e| format!("{e:?}"))
        };
        for body in [
            "print(b\"ab\")",
            "print(u\"ab\")",
            "return len(b\"ab\")",
            "return b\"ab\" + \"c\"",
            "return \"ab\" == b\"ab\"",
            "return b\"ab\".upper()",
            "return \"a\" in b\"ab\"",
            "return [c for c in b\"ab\"]",
            "for c in b\"ab\":\n        print(c)",
            "return f\"{b\"ab\"}\"",
        ] {
            let error = check(body).unwrap_err();
            assert!(error.contains("drop the `b` or `u`") && error.contains("line 2"), "{body}: {error}");
        }
        for body in ["return p == b\"ab\"", "return type(b\"ab\")", "let q = b\"ab\"\n    return f(q)", "return b\"ab\" + 1"] {
            assert_eq!(check(body), Ok(()), "{body}");
        }
    }
}
