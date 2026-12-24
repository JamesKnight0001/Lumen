//! Operators, map keys and formatting.

use super::*;
use crate::int_ops::{arithmetic, IntOp};

impl MapHost for Interp {
    fn text_of(&mut self, v: &Value) -> Result<LStr, String> {
        self.format_val(v, true, 0)
    }

    fn key_method(&mut self, recv: Value, name: &str, args: Vec<Value>) -> Option<Result<Value, String>> {
        self.call_dunder(recv, name, args)
    }

    fn has_key_method(&mut self, recv: &Value, name: &str) -> bool {
        matches!(recv, Value::Struct { name: s, .. } if self.method(s, name).is_some())
    }

    fn key_truthy(&mut self, v: &Value) -> Result<bool, String> {
        self.value_truthy(v)
    }

    fn ordered(&mut self, op: BinOp, a: &Value, b: &Value) -> Result<Value, String> {
        match self.try_binary_dunder(op, a, b) {
            Some(result) => result,
            None => self.binop(op, a.clone(), b.clone()),
        }
    }
}

impl Interp {
    pub(super) fn value_truthy(&mut self, v: &Value) -> Result<bool, String> {
        match v {
            Value::Bool(b) => Ok(*b),
            Value::Nil => Ok(false),
            Value::Struct { .. } => {
                if let Some(res) = self.call_dunder(v.clone(), "__bool__", Vec::new()) {
                    match res? {
                        Value::Bool(b) => Ok(b),
                        _ => Err("__bool__ must return bool".into()),
                    }
                } else {
                    Err(not_a_condition(v))
                }
            }
            _ => Err(not_a_condition(v)),
        }
    }

    pub(super) fn value_in(&mut self, x: &Value, container: &Value) -> Result<bool, String> {
        match container {
            Value::List(items) => content_eq::contains(self, items, x),
            Value::Map(entries) => self.map_has(entries, x),
            Value::Str(hay) => match x {
                Value::Str(needle) => Ok(crate::lstr::find_bytes(hay.as_bytes(), needle.as_bytes(), 0).is_some()),
                _ => Err("'in' on a string requires a string on the left".into()),
            },
            s @ Value::Struct { .. } => {
                if let Some(res) = self.call_dunder(s.clone(), "__contains__", vec![x.clone()]) {
                    let rv = res?;
                    self.value_truthy(&rv)
                } else {
                    iterate::contains(self, s, x)?.ok_or_else(|| iterate::NOT_IN.into())
                }
            }
            _ => Err("'in' requires a list, map, or string on the right".into()),
        }
    }

    pub(super) fn call_dunder(
        &mut self,
        recv: Value,
        method: &str,
        args: Vec<Value>,
    ) -> Option<Result<Value, String>> {
        let m = match &recv {
            Value::Struct { name, .. } => self.method(name, method)?,
            _ => return None,
        };
        let mut full = Vec::with_capacity(1 + args.len());
        full.push(recv);
        full.extend(args);
        Some(self.invoke(&m, full))
    }

    pub(super) fn try_binary_dunder(
        &mut self,
        op: BinOp,
        l: &Value,
        r: &Value,
    ) -> Option<Result<Value, String>> {
        match op {
            BinOp::Add | BinOp::AddAssign => self.call_dunder(l.clone(), "__add__", vec![r.clone()]),
            BinOp::Sub => self.call_dunder(l.clone(), "__sub__", vec![r.clone()]),
            BinOp::Mul => self.call_dunder(l.clone(), "__mul__", vec![r.clone()]),
            BinOp::Div => self.call_dunder(l.clone(), "__div__", vec![r.clone()]),
            BinOp::FloorDiv => self.call_dunder(l.clone(), "__floordiv__", vec![r.clone()]),
            BinOp::Mod => self.call_dunder(l.clone(), "__mod__", vec![r.clone()]),
            BinOp::Pow => self.call_dunder(l.clone(), "__pow__", vec![r.clone()]),
            BinOp::MatMul => self.call_dunder(l.clone(), "__matmul__", vec![r.clone()]),
            BinOp::BitAnd => self.call_dunder(l.clone(), "__bitand__", vec![r.clone()]),
            BinOp::BitOr => self.call_dunder(l.clone(), "__bitor__", vec![r.clone()]),
            BinOp::BitXor => self.call_dunder(l.clone(), "__bitxor__", vec![r.clone()]),
            BinOp::Shl => self.call_dunder(l.clone(), "__shl__", vec![r.clone()]),
            BinOp::Shr => self.call_dunder(l.clone(), "__shr__", vec![r.clone()]),
            BinOp::Eq => self.call_dunder(l.clone(), "__eq__", vec![r.clone()]).map(|res| {
                let rv = res?;
                Ok(Value::Bool(self.value_truthy(&rv)?))
            }),
            BinOp::Ne => {
                if let Some(res) = self.call_dunder(l.clone(), "__ne__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.call_dunder(l.clone(), "__eq__", vec![r.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(!self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::Lt => self.call_dunder(l.clone(), "__lt__", vec![r.clone()]).map(|res| {
                let rv = res?;
                Ok(Value::Bool(self.value_truthy(&rv)?))
            }),
            BinOp::Gt => {
                if let Some(res) = self.call_dunder(l.clone(), "__gt__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.call_dunder(r.clone(), "__lt__", vec![l.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::Le => {
                if let Some(res) = self.call_dunder(l.clone(), "__le__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.call_dunder(r.clone(), "__lt__", vec![l.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(!self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::Ge => {
                if let Some(res) = self.call_dunder(l.clone(), "__ge__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.call_dunder(l.clone(), "__lt__", vec![r.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(!self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::In => self
                .call_dunder(r.clone(), "__contains__", vec![l.clone()])
                .map(|res| {
                    let rv = res?;
                    Ok(Value::Bool(self.value_truthy(&rv)?))
                }),
            BinOp::NotIn => self
                .call_dunder(r.clone(), "__contains__", vec![l.clone()])
                .map(|res| {
                    let rv = res?;
                    Ok(Value::Bool(!self.value_truthy(&rv)?))
                }),
            _ => None,
        }
    }

    pub(super) fn format_val(&mut self, v: &Value, top: bool, depth: u32) -> Result<LStr, String> {
        if depth >= Value::REPR_DEPTH_LIMIT {
            return Ok("...".into());
        }
        match v {
            Value::Str(s) => {
                if top {
                    Ok(s.as_ref().clone())
                } else {
                    Ok(s.quoted())
                }
            }
            Value::List(items) => {
                let snap = items.borrow().clone();
                let mut parts = Vec::with_capacity(snap.len());
                for item in &snap {
                    parts.push(self.format_val(item, false, depth + 1)?);
                }
                Ok(LStr::listing("[", &parts, "]"))
            }
            Value::Map(entries) => {
                let snap: Vec<(Value, Value)> = entries
                    .borrow()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                let mut parts = Vec::with_capacity(snap.len());
                for (k, val) in &snap {
                    let ks = self.format_val(k, false, depth + 1)?;
                    let vs = self.format_val(val, false, depth + 1)?;
                    parts.push(LStr::entry(ks, &vs));
                }
                Ok(LStr::listing("{", &parts, "}"))
            }
            Value::Struct { name, fields } => {
                if !top {
                    if let Some(res) = self.call_dunder(v.clone(), "__repr__", Vec::new()) {
                        return match res? {
                            Value::Str(s) => Ok(s.as_ref().clone()),
                            _ => Err("__repr__ must return str".into()),
                        };
                    }
                }
                if let Some(res) = self.call_dunder(v.clone(), "__str__", Vec::new()) {
                    return match res? {
                        Value::Str(s) => Ok(s.as_ref().clone()),
                        _ => Err("__str__ must return str".into()),
                    };
                }
                let snap = fields.borrow().clone();
                super::enum_values::struct_text(name, &snap, |v| self.format_val(v, false, depth + 1))
            }
            other => Ok(other.to_string().into()),
        }
    }

    pub(crate) fn binop(&mut self, op: BinOp, l: Value, r: Value) -> Result<Value, String> {
        use Value::*;
        Ok(match (op, l, r) {
            (BinOp::Add | BinOp::AddAssign, Int(a), Int(b)) => Int(arithmetic(IntOp::Add, a, b)?),
            (BinOp::Sub, Int(a), Int(b)) => Int(arithmetic(IntOp::Sub, a, b)?),
            (BinOp::Mul, Int(a), Int(b)) => Int(arithmetic(IntOp::Mul, a, b)?),
            (BinOp::MatMul, _, _) => {
                return Err("operator '@' requires a struct implementing __matmul__".into());
            }

            (BinOp::Pow, Int(a), Int(b)) if b >= 0 => Int(arithmetic(IntOp::Pow, a, b)?),
            (BinOp::Pow, Int(a), Int(b)) => Float((a as f64).powf(b as f64)),
            (BinOp::Div | BinOp::FloorDiv, Int(_), Int(0)) => return Err("division by zero".into()),
            (BinOp::Div, Int(a), Int(b)) => Int(arithmetic(IntOp::Div, a, b)?),
            (BinOp::FloorDiv, Int(a), Int(b)) => Int(arithmetic(IntOp::FloorDiv, a, b)?),
            (BinOp::Mod, Int(a), Int(b)) => {
                if b == 0 {
                    return Err("modulo by zero".into());
                }
                Int(a.wrapping_rem(b))
            }
            (BinOp::Add | BinOp::AddAssign, Float(a), Float(b)) => Float(a + b),
            (BinOp::Sub, Float(a), Float(b)) => Float(a - b),
            (BinOp::Mul, Float(a), Float(b)) => Float(a * b),
            (BinOp::Pow, Float(a), Float(b)) => Float(a.powf(b)),
            (BinOp::Div, Float(a), Float(b)) => Float(a / b),
            (BinOp::FloorDiv, Float(a), Float(b)) => Float((a / b).floor()),
            (BinOp::Mod, Float(a), Float(b)) => Float(a % b),

            (op, Int(a), Float(b)) if !needs_ints(op) => return self.binop(op, Float(a as f64), Float(b)),
            (op, Float(a), Int(b)) if !needs_ints(op) => return self.binop(op, Float(a), Float(b as f64)),
            (BinOp::Add | BinOp::AddAssign, Str(a), Str(b)) => Str(Rc::new(a.concat(&b))),
            (BinOp::Add, List(a), List(b)) => sequences::join(&a, &b)?,
            (BinOp::AddAssign, List(a), List(b)) => {
                sequences::extend(&a, &b);
                List(a)
            }
            (BinOp::Mul, List(a), Int(n)) | (BinOp::Mul, Int(n), List(a)) => sequences::repeat_list(&a, n)?,
            (BinOp::Mul, Str(s), Int(n)) | (BinOp::Mul, Int(n), Str(s)) => {
                Value::text(sequences::repeat_text(s.as_bytes(), n)?)
            }
            (BinOp::Eq, a, b) => Bool(content_eq::equal(self, &a, &b)?),
            (BinOp::Ne, a, b) => Bool(!content_eq::equal(self, &a, &b)?),

            (BinOp::In, x, c) => Bool(self.value_in(&x, &c)?),
            (BinOp::NotIn, x, c) => Bool(!self.value_in(&x, &c)?),
            (op @ (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge), List(a), List(b)) => {
                order::lists(self, op, &a, &b, 0)?
            }
            (BinOp::Lt, Int(a), Int(b)) => Bool(a < b),
            (BinOp::Le, Int(a), Int(b)) => Bool(a <= b),
            (BinOp::Gt, Int(a), Int(b)) => Bool(a > b),
            (BinOp::Ge, Int(a), Int(b)) => Bool(a >= b),
            (BinOp::Lt, Float(a), Float(b)) => Bool(a < b),
            (BinOp::Le, Float(a), Float(b)) => Bool(a <= b),
            (BinOp::Gt, Float(a), Float(b)) => Bool(a > b),
            (BinOp::Ge, Float(a), Float(b)) => Bool(a >= b),

            (BinOp::Lt, Str(a), Str(b)) => Bool(a < b),
            (BinOp::Le, Str(a), Str(b)) => Bool(a <= b),
            (BinOp::Gt, Str(a), Str(b)) => Bool(a > b),
            (BinOp::Ge, Str(a), Str(b)) => Bool(a >= b),
            (BinOp::BitAnd, Int(a), Int(b)) => Int(a & b),
            (BinOp::BitOr, Int(a), Int(b)) => Int(a | b),
            (BinOp::BitXor, Int(a), Int(b)) => Int(a ^ b),
            (BinOp::Shl, Int(a), Int(b)) => {
                if b < 0 {
                    return Err("negative shift count".into());
                }
                if b >= 64 {
                    Int(0)
                } else {
                    Int(((a as u64) << (b as u32)) as i64)
                }
            }
            (BinOp::Shr, Int(a), Int(b)) => {
                if b < 0 {
                    return Err("negative shift count".into());
                }
                if b >= 64 {
                    Int(if a < 0 { -1 } else { 0 })
                } else {
                    Int(a >> (b as u32))
                }
            }
            (op, a, b) => return Err(operand_error(op, &a, &b)),
        })
    }
}

/// What `type()` says.
pub(crate) fn kind_name(v: &Value) -> &str {
    match v {
        Value::Int(_) => "i64",
        Value::Float(_) => "f64",
        Value::Bool(_) => "bool",
        Value::Str(_) => "str",
        Value::List(_) => "list",
        Value::Map(_) => "map",
        Value::Func(..) => "fn",
        Value::Struct { name, .. } => crate::imports::source_name(name),
        Value::CBuf(_) => "cbuf",
        Value::Nil => "nil",
    }
}

/// The error for a builtin that cannot take `args`. `die_needs` in the C
/// runtime says the same.
pub(crate) fn wrong_argument(name: &str, args: &[Value]) -> String {
    let what = match name {
        "len" => "a string, a list, a map or a struct with `__len__`",
        "int" | "float" => "a number or a string",
        "abs" | "round" => "a number",
        "is_digit" | "is_alpha" | "is_space" => "a string",
        "enumerate" => "a list",
        "zip" => return "zip() arguments must be lists".to_string(),
        _ => {
            let kinds: Vec<&str> = args.iter().map(kind_name).collect();
            return format!("{name}() cannot take these arguments: {}", kinds.join(", "));
        }
    };
    format!("{name}() needs {what}, not {}", args.first().map_or("nil", kind_name))
}

/// The error for an argument that must be a string. `as_str` in the C runtime
/// says the same.
pub(crate) fn not_a_string(v: &Value) -> String {
    format!("expected a string, got {}", kind_name(v))
}

/// The error for a range whose bounds or step are not all ints.
/// `lumen_range_bound` in the C runtime says the same.
pub(crate) fn range_error(values: &[&Value]) -> String {
    let wrong = values.iter().find(|v| !matches!(v, Value::Int(_)));
    format!("a range needs ints, not {}", wrong.map_or("nil", |v| kind_name(v)))
}

/// The error for `xs[v:]`. `slice_bound` in the C runtime says the same.
pub(crate) fn slice_bound_error(v: &Value) -> String {
    let hint = if matches!(v, Value::Nil) { "; leave it out for the start or the end, as in `xs[:]`" } else { "" };
    format!("a slice bound must be an int, got {}{hint}", kind_name(v))
}

/// The error for `v.field` on a value without fields. `verb` is `read` or
/// `set`. `lumen_die_not_struct` in the C runtime says the same.
pub(crate) fn no_fields(verb: &str, field: &str, v: &Value) -> String {
    let advice = match v {
        Value::Map(_) => format!("; write `[\"{field}\"]`"),
        Value::Str(_) if verb == "read" && matches!(field, "message" | "msg" | "args") => {
            "; the value is the text itself".to_string()
        }
        _ => String::new(),
    };
    format!("cannot {verb} field '{field}' on {}{advice}", kind_name(v))
}

/// The error for `v[key] = x`. `lumen_index_set` in the C runtime says the same.
pub(super) fn cannot_set_item(v: &Value) -> String {
    format!("cannot set an item of {}", kind_name(v))
}

/// The error for `v[key]` on a value without elements. `lumen_index` in the C
/// runtime says the same.
pub(super) fn cannot_index(v: &Value) -> String {
    format!("cannot index {}", kind_name(v))
}

/// The error for a call of a value that is no function. `as_func` in the C
/// runtime says the same.
pub(crate) fn cannot_call(v: &Value) -> String {
    format!("cannot call {}: it is no function", kind_name(v))
}

/// The error for `op` between these values. The C runtime's `operand_die`
/// words it the same way.
pub(super) fn operand_error(op: BinOp, a: &Value, b: &Value) -> String {
    let symbol = match op {
        BinOp::Add | BinOp::AddAssign => "+",

        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::MatMul => "@",
        BinOp::Pow => "**",
        BinOp::Div => "/",
        BinOp::FloorDiv => "//",
        BinOp::Mod => "%",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
        BinOp::And => "and",
        BinOp::Or => "or",
        BinOp::Coalesce => "??",
        BinOp::In => "in",
        BinOp::NotIn => "not in",
    };
    let hint = match (op, a, b) {
                (BinOp::Add | BinOp::AddAssign, Value::Str(_), _) | (BinOp::Add | BinOp::AddAssign, _, Value::Str(_)) => {
            "; convert with str(x) or use f\"...\""
        }
        (BinOp::Add | BinOp::AddAssign, Value::List(_), _) => "; a.push(b) adds one item to a list",
        _ => "",
    };
    format!("unsupported operands for {symbol}: {} and {}{hint}", kind_name(a), kind_name(b))
}

/// Operators on bits, which do not convert an int to a float.
fn needs_ints(op: BinOp) -> bool {
    matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr)
}

/// The error for an index that is not in a list or string. The runtime has the
/// same text in `index_fail`.
pub(crate) fn index_error(index: i64, len: usize, of: &str) -> String {
    let (what, one) = if of == "string" { ("byte", len == 1) } else { ("item", len == 1) };
    format!("index out of range: {index}, but the {of} has {len} {what}{}", if one { "" } else { "s" })
}

/// The error for a condition that is neither a bool nor nil. The runtime has
/// the same text in `lumen_truthy`.
pub(crate) fn not_a_condition(v: &Value) -> String {
    let kind = kind_name(v);
    let test = match v {
        Value::Int(_) | Value::Float(_) => "`x != 0`",
        Value::Str(_) | Value::List(_) | Value::Map(_) => "`len(x) > 0` or `x != nil`",
        _ => "`x != nil`",
    };
    format!("condition must be a bool, got {kind}; compare it, as in {test}")
}

/// The error for a unary operator on this value.
pub(crate) fn unary_error(symbol: &str, v: &Value) -> String {
    if symbol == "not" {
        return not_a_condition(v);
    }
    format!("unsupported operand for {symbol}: {}", kind_name(v))
}

impl order::LessThan for Interp {
    fn same(&mut self, a: &Value, b: &Value) -> Result<bool, String> {
        content_eq::equal(self, a, b)
    }

    fn less(&mut self, a: &Value, b: &Value) -> Option<Result<bool, String>> {
        let result = self.call_dunder(a.clone(), "__lt__", vec![b.clone()])?;
        Some(result.and_then(|v| self.value_truthy(&v)))
    }
}
