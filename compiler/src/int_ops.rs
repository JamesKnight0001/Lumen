//! Arithmetic on `int`, which has 64 bits. A result that does not fit raises an
//! error on every engine; `math.wrapping_add`, `wrapping_sub` and `wrapping_mul`
//! wrap around instead.

use crate::ast::BinOp;
use crate::interp::Value;

/// What overflowed. The number is the argument of `lumen_int_overflow` in the
/// runtime, whose table has the same order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IntOp {
    Add,
    Sub,
    Mul,
    Pow,
    FloorDiv,
    Div,
    Neg,
    Abs,
    Sum,
    Lcm,
}

impl IntOp {
    /// The operators that can overflow and that native code computes itself.
    pub(crate) fn of(op: BinOp) -> Option<Self> {
        match op {
            BinOp::Add | BinOp::AddAssign => Some(Self::Add),
            BinOp::Sub => Some(Self::Sub),
            BinOp::Mul => Some(Self::Mul),
            _ => None,
        }
    }

    #[cold]
    pub(crate) fn overflow(self) -> String {
        let (what, wrap) = match self {
            Self::Add => ("`+`", ", or math.wrapping_add to wrap around"),
            Self::Sub => ("`-`", ", or math.wrapping_sub to wrap around"),
            Self::Mul => ("`*`", ", or math.wrapping_mul to wrap around"),
            Self::Pow => ("`**`", ""),
            Self::FloorDiv => ("`//`", ""),
            Self::Div => ("`/`", ""),
            Self::Neg => ("`-`", ""),
            Self::Abs => ("abs()", ""),
            Self::Sum => ("sum()", ""),
            Self::Lcm => ("math.lcm()", ""),
        };
        format!("integer overflow: the result of {what} does not fit in 64 bits; use floats or bigint{wrap}")
    }
}

/// `a op b`; None when the result does not fit or `op` does not apply. A zero
/// divisor also gives None: callers check it first.
#[inline(always)]
pub(crate) fn checked(op: IntOp, a: i64, b: i64) -> Option<i64> {
    match op {
        IntOp::Add | IntOp::Sum => a.checked_add(b),
        IntOp::Sub => a.checked_sub(b),
        IntOp::Mul => a.checked_mul(b),
        IntOp::Div => a.checked_div(b),
        IntOp::FloorDiv => {
            let q = a.checked_div(b)?;
            Some(if a % b != 0 && (a < 0) != (b < 0) { q - 1 } else { q })
        }
        IntOp::Pow => power(a, b),
        IntOp::Neg | IntOp::Abs | IntOp::Lcm => None,
    }
}

/// `base ** exponent` for an exponent from 0 on, which may be larger than 32 bits.
fn power(base: i64, exponent: i64) -> Option<i64> {
    match (base, u32::try_from(exponent)) {
        (_, Ok(e)) => base.checked_pow(e),
        (0 | 1, Err(_)) => Some(base),
        (-1, Err(_)) => Some(if exponent % 2 == 0 { 1 } else { -1 }),
        _ => None,
    }
}

pub(crate) fn arithmetic(op: IntOp, a: i64, b: i64) -> Result<i64, String> {
    checked(op, a, b).ok_or_else(|| op.overflow())
}

pub(crate) fn negate(n: i64) -> Result<i64, String> {
    n.checked_neg().ok_or_else(|| IntOp::Neg.overflow())
}

pub(crate) fn absolute(n: i64) -> Result<i64, String> {
    n.checked_abs().ok_or_else(|| IntOp::Abs.overflow())
}

/// `math.wrapping_add` and the like.
pub(crate) fn wrapping(name: &str, args: &[Value], f: fn(i64, i64) -> i64) -> Result<Value, String> {
    match args {
        [Value::Int(a), Value::Int(b)] => Ok(Value::Int(f(*a, *b))),
        _ => Err(format!("{name} takes two ints")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_that_do_not_fit_are_none() {
        use IntOp::*;
        for (op, a, b, expected) in [
            (Add, i64::MAX, 1, None),
            (Add, i64::MAX, -1, Some(i64::MAX - 1)),
            (Sub, i64::MIN, 1, None),
            (Mul, 1 << 62, 2, None),
            (Mul, -(1 << 62), 2, Some(i64::MIN)),
            (Pow, 2, 62, Some(1 << 62)),
            (Pow, 2, 63, None),
            (Pow, -2, 63, Some(i64::MIN)),
            (Pow, -1, i64::MAX, Some(-1)),
            (Pow, 0, i64::MAX, Some(0)),
            (Pow, 3, 1 << 40, None),
            (FloorDiv, i64::MIN, -1, None),
            (FloorDiv, -7, 2, Some(-4)),
            (FloorDiv, 7, -2, Some(-4)),
            (FloorDiv, i64::MIN, 1, Some(i64::MIN)),
            (Div, i64::MIN, -1, None),
            (Div, -7, 2, Some(-3)),
        ] {
            assert_eq!(checked(op, a, b), expected, "{op:?} {a} {b}");
        }
    }
}
