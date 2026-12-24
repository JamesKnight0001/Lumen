//! The first value of a `static` in a freestanding program: numbers, text,
//! addresses, and arrays and structs of them, such as a table of commands.

use super::types::fs_scalar_llty;
use super::*;

/// What initializers may refer to, and what they add to the module.
pub(super) struct Statics<'a> {
    pub cabi: &'a CLayout,
    /// The symbol of each static.
    pub symbols: HashMap<String, String>,
    pub fns: &'a BTreeMap<String, &'a FnDef>,
    /// Texts that the initializers point to.
    pub globals: String,
    pub str_count: usize,
    /// Functions whose address is taken.
    pub taken: BTreeSet<String>,
}

/// The type, the alignment and the value, as LLVM writes them.
type Init = (String, usize, String);

fn type_of(ct: &CType) -> Type {
    let named = |n: &str| Type::Named(n.into());
    match ct {
        CType::I8 => named("i8"),
        CType::U8 => named("u8"),
        CType::I16 => named("i16"),
        CType::U16 => named("u16"),
        CType::I32 => named("i32"),
        CType::U32 => named("u32"),
        CType::I64 => named("i64"),
        CType::U64 => named("u64"),
        CType::F32 => named("f32"),
        CType::F64 => named("f64"),
        CType::Bool => named("bool"),
        CType::Struct(name) => named(name),
        CType::Array(elem, n) => Type::Array(Box::new(type_of(elem)), ArrayLen::Lit(*n)),
        _ => named("ptr"),
    }
}

/// Fields or items of these types and values, one after the other.
fn packed(parts: &[(String, String)]) -> (String, String) {
    let types: Vec<&str> = parts.iter().map(|(t, _)| t.as_str()).collect();
    let values: Vec<String> = parts.iter().map(|(t, v)| format!("{t} {v}")).collect();
    (format!("<{{ {} }}>", types.join(", ")), format!("<{{ {} }}>", values.join(", ")))
}

impl Statics<'_> {
    pub(super) fn init(&mut self, ty: &Type, val: &Expr, name: &str) -> Result<Init, String> {
        if let Ok((llty, align)) = fs_scalar_llty(ty) {
            return Ok((llty.to_string(), align, self.scalar(llty, val, name)?));
        }
        let fail = |why: &str| Err(format!("freestanding static '{name}': {why}"));
        let Ok(ct) = self.cabi.resolve_type(ty) else {
            return fail(&format!("unsupported type {ty:?}"));
        };
        let (size, align) = (ct.size(self.cabi), ct.align(self.cabi).max(1));
        match (&ct, val) {
            (_, Expr::Zeroed) => Ok((format!("[{size} x i8]"), align, "zeroinitializer".into())),
            (CType::Array(elem, n), Expr::List(items)) => {
                if items.len() != *n {
                    return fail(&format!("the array has {n} items, the list {}", items.len()));
                }
                let elem = type_of(elem);
                let mut parts = Vec::with_capacity(*n);
                for item in items {
                    let (t, _, v) = self.init(&elem, item, name)?;
                    parts.push((t, v));
                }
                let (t, v) = match parts.split_first() {
                    Some(((t, _), rest)) if rest.iter().all(|(other, _)| other == t) => {
                        let values: Vec<String> = parts.iter().map(|(t, v)| format!("{t} {v}")).collect();
                        (format!("[{n} x {t}]"), format!("[{}]", values.join(", ")))
                    }
                    _ => packed(&parts),
                };
                Ok((t, align, v))
            }
            (CType::Struct(sname), Expr::Call { .. } | Expr::NamedCall { .. }) => {
                self.structure(sname, val, name)
            }
            (CType::Struct(sname), _) => fail(&format!("expected {sname}(...) or zeroed()")),
            _ => fail("expected a list with every item, or zeroed()"),
        }
    }

    fn structure(&mut self, sname: &str, val: &Expr, name: &str) -> Result<Init, String> {
        let fail = |why: String| Err(format!("freestanding static '{name}': {why}"));
        let Some(cst) = self.cabi.get(sname) else {
            return fail(format!("unknown struct {sname}"));
        };
        if cst.is_union {
            return fail("a union can only start as zeroed()".into());
        }
        let is_it = |callee: &Expr| matches!(callee, Expr::Ident(id) if id == sname);
        let args: Vec<Expr> = match val {
            Expr::Call { callee, args } if is_it(callee) => args.clone(),
            Expr::NamedCall { callee, args } if is_it(callee) => {
                let given = |field: &str| args.iter().find(|(k, _)| k == field).map(|(_, v)| v.clone());
                cst.fields.iter().map(|f| given(&f.name).unwrap_or(Expr::Zeroed)).collect()
            }
            _ => return fail(format!("expected {sname}(...) or zeroed()")),
        };
        if args.len() != cst.fields.len() {
            return fail(format!("{sname} has {} fields, got {}", cst.fields.len(), args.len()));
        }
        let mut parts = Vec::new();
        let mut at = 0;
        let pad_to = |parts: &mut Vec<(String, String)>, at: usize, offset: usize| {
            if offset > at {
                parts.push((format!("[{} x i8]", offset - at), "zeroinitializer".into()));
            }
        };
        for (field, value) in cst.fields.iter().zip(&args) {
            pad_to(&mut parts, at, field.offset);
            let (t, _, v) = self.init(&type_of(&field.ty), value, name)?;
            parts.push((t, v));
            at = field.offset + field.ty.size(self.cabi);
        }
        pad_to(&mut parts, at, cst.size);
        let (t, v) = packed(&parts);
        Ok((t, cst.align.max(1), v))
    }

    fn scalar(&mut self, llty: &str, val: &Expr, name: &str) -> Result<String, String> {
        let real = |f: f64| {
            let f = if llty == "float" { f64::from(f as f32) } else { f };
            format!("0x{:016X}", f.to_bits())
        };
        let is_real = matches!(llty, "float" | "double");
        let int = |n: i64| -> Result<String, String> {
            let bits = llty.strip_prefix('i').and_then(|b| b.parse::<u32>().ok()).unwrap_or(64);
            if bits < 64 && !(-(1i64 << (bits - 1))..1i64 << bits).contains(&n) {
                return Err(format!("freestanding static '{name}': {n} does not fit in {bits} bits"));
            }
            Ok(match (llty, n) {
                ("ptr", 0) => "null".into(),
                ("ptr", n) => format!("inttoptr (i64 {n} to ptr)"),
                _ if is_real => real(n as f64),
                _ => n.to_string(),
            })
        };
        match val {
            Expr::Zeroed | Expr::Nil => int(0),
            Expr::Int(n) => int(*n),
            Expr::Float(f) if is_real => Ok(real(*f)),
            Expr::Unary { op: UnOp::Neg, expr } if matches!(**expr, Expr::Int(_)) => {
                let Expr::Int(n) = **expr else { unreachable!() };
                int(n.wrapping_neg())
            }
            Expr::Unary { op: UnOp::Neg, expr } if is_real && matches!(**expr, Expr::Float(_)) => {
                let Expr::Float(f) = **expr else { unreachable!() };
                Ok(real(-f))
            }
            Expr::Bool(b) if llty == "i8" => Ok(u8::from(*b).to_string()),
            Expr::ByteStr(bytes) if llty == "ptr" => {
                let g = format!("@.fs_bstr{}", self.str_count);
                self.str_count += 1;
                self.globals.push_str(&bytes_global(&g, bytes));
                Ok(g)
            }
            Expr::AddrOf(of) if llty == "ptr" => {
                let symbol = match &**of {
                    Expr::Ident(n) => self.symbols.get(n).cloned().or_else(|| {
                        self.fns.contains_key(n).then(|| {
                            self.taken.insert(n.clone());
                            n.clone()
                        })
                    }),
                    _ => None,
                };
                symbol.map(|s| format!("@{s}")).ok_or_else(|| {
                    format!("freestanding static '{name}': `&` here takes the name of a function or a static")
                })
            }
            _ => Err(format!(
                "freestanding static '{name}': the first value must be known when the program is built: a number, \
                 `b\"text\"`, `&name` of a function or static, a list or struct of these, or zeroed()"
            )),
        }
    }
}

/// A constant with these bytes, followed by a zero byte.
pub(super) fn bytes_global(symbol: &str, bytes: &[u8]) -> String {
    let mut enc = String::with_capacity(bytes.len() * 3);
    for &b in bytes {
        if (0x20..=0x7e).contains(&b) && b != b'\\' && b != b'"' {
            enc.push(b as char);
        } else {
            let _ = write!(enc, "\\{b:02X}");
        }
    }
    let n = bytes.len() + 1;
    format!("{symbol} = private unnamed_addr constant [{n} x i8] c\"{enc}\\00\", align 1\n")
}
