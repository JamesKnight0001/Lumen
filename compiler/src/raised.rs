//! The value of a `raise`, on its way to the `catch`.
//!
//! In the interpreter and the VM an error travels as a `String`, its message.
//! `Raised` keeps the value beside it, and the bytes of a string that is not
//! UTF-8. Native code has `lumen_raise` and `lumen_caught` in
//! `runtime/lumen_rt/errors.c`.

use crate::interp::Value;
use crate::lstr::LStr;
use std::rc::Rc;

#[derive(Default, Clone)]
pub struct Raised(Option<(String, Value)>);

impl Raised {
    /// Remember `value` and give the text that travels. `message` is the
    /// string form of the value.
    pub fn raise(&mut self, value: Value, message: LStr) -> String {
        let text = message.to_string();
        let is_plain = matches!(&value, Value::Str(s) if s.as_utf8().is_some());
        self.0 = (!is_plain).then(|| (text.clone(), value));
        text
    }

    /// What `catch` gets from an error that arrives as `text`: the raised
    /// value, or the message of an error of the language.
    pub fn catch(&mut self, text: String) -> Value {
        match self.0.take() {
            Some((message, value)) if message == text => value,
            _ => Value::text(text),
        }
    }
}

/// Whether these are one value: the same object, or equal numbers.
pub fn is_same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Str(x), Value::Str(y)) => Rc::ptr_eq(x, y),
        (Value::List(x), Value::List(y)) => Rc::ptr_eq(x, y),
        (Value::Map(x), Value::Map(y)) => Rc::ptr_eq(x, y),
        (Value::CBuf(x), Value::CBuf(y)) => Rc::ptr_eq(x, y),
        (Value::Struct { fields: x, .. }, Value::Struct { fields: y, .. }) => Rc::ptr_eq(x, y),
        (Value::Func(f, x), Value::Func(g, y)) => Rc::ptr_eq(f, g) && Rc::ptr_eq(x, y),
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x.to_bits() == y.to_bits(),
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Nil, Value::Nil) => true,
        _ => false,
    }
}
