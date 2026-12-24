//! The elements of a tensor: floats for f32 and doubles for every other type.
//!
//! A gradient keeps the precision of its computation, so the gradient of an
//! f32 tensor is made of doubles although its type is f32.

use super::walk::Run;
use super::DType;
use crate::tensor_memory::{buffer, collect, zeros, Number};

const WHO: &str = "tensor.nd";

pub(super) enum Store {
    F32(Vec<f32>),
    F64(Vec<f64>),
}

/// Runs `$body` with `$data` as the vector of either kind.
macro_rules! each {
    ($store:expr, $data:ident => $body:expr) => {
        match $store {
            Store::F32($data) => $body,
            Store::F64($data) => $body,
        }
    };
}
pub(super) use each;

pub(super) trait Element: Number {
    fn get(self) -> f64;
    fn put(v: f64) -> Self;
}
impl Element for f32 {
    fn get(self) -> f64 {
        self as f64
    }
    fn put(v: f64) -> Self {
        v as f32
    }
}
impl Element for f64 {
    fn get(self) -> f64 {
        self
    }
    fn put(v: f64) -> Self {
        v
    }
}

impl Store {
    /// The bytes that an element of this type takes.
    pub fn width(dtype: DType) -> usize {
        if dtype == DType::F32 { 4 } else { 8 }
    }

    pub fn len(&self) -> usize {
        each!(self, data => data.len())
    }

    pub fn element_width(&self) -> usize {
        match self {
            Store::F32(_) => 4,
            Store::F64(_) => 8,
        }
    }

    pub fn get(&self, i: usize) -> f64 {
        each!(self, data => data[i].get())
    }

    pub fn zeros(dtype: DType, n: usize) -> Result<Self, String> {
        Ok(match dtype {
            DType::F32 => Store::F32(zeros(n, WHO)?),
            _ => Store::F64(zeros(n, WHO)?),
        })
    }

    /// `n` values, rounded to the type.
    pub fn collect(dtype: DType, n: usize, values: impl Iterator<Item = f64>) -> Result<Self, String> {
        Ok(match dtype {
            DType::F32 => Store::F32(collect(n, values.map(|v| v as f32), WHO)?),
            DType::F64 => Store::F64(collect(n, values, WHO)?),
            _ => Store::F64(collect(n, values.map(|v| dtype.quantize(v)), WHO)?),
        })
    }

    /// `f` of each element, rounded to the type.
    pub fn map(&self, dtype: DType, f: impl Fn(f64) -> f64) -> Result<Self, String> {
        each!(self, data => Self::collect(dtype, data.len(), data.iter().map(|&x| f(x.get()))))
    }

    /// The elements at `positions`, in the same kind of storage.
    pub fn pick(&self, n: usize, positions: impl Iterator<Item = usize>) -> Result<Self, String> {
        Ok(match self {
            Store::F32(data) => Store::F32(collect(n, positions.map(|i| data[i]), WHO)?),
            Store::F64(data) => Store::F64(collect(n, positions.map(|i| data[i]), WHO)?),
        })
    }

    /// Whether no element reaches `limit`.
    pub fn all_below(&self, limit: f64) -> bool {
        each!(self, data => data.iter().all(|x| x.get().abs() < limit))
    }

    pub fn sum(&self) -> f64 {
        each!(self, data => data.iter().map(|x| x.get()).sum())
    }

    /// Softmax of each row of `last` elements.
    pub fn softmax(&self, dtype: DType, last: usize) -> Result<Self, String> {
        fn rows<T: Element, O>(data: &[T], last: usize, round: impl Fn(f64) -> O) -> Result<Vec<O>, String> {
            let mut out = buffer(data.len(), WHO)?;
            let mut powers = zeros::<f64>(if data.is_empty() { 0 } else { last }, WHO)?;
            for row in data.chunks_exact(last) {
                let most = row.iter().map(|x| x.get()).fold(f64::NEG_INFINITY, f64::max);
                for (power, x) in powers.iter_mut().zip(row) {
                    *power = (x.get() - most).exp();
                }
                let sum: f64 = powers.iter().sum();
                out.extend(powers.iter().map(|&power| round(power / sum)));
            }
            Ok(out)
        }
        Ok(each!(self, data => match dtype {
            DType::F32 => Store::F32(rows(data, last, |v| v as f32)?),
            _ => Store::F64(rows(data, last, |v| dtype.quantize(v))?),
        }))
    }

    /// `f` of the elements of `a` and `b` that each run names.
    pub fn combine(
        dtype: DType,
        n: usize,
        runs: impl Iterator<Item = Run>,
        a: &Store,
        b: &Store,
        f: impl Fn(f64, f64) -> f64,
    ) -> Result<Self, String> {
        fn same<T: Element>(out: &mut Vec<T>, run: Run, a: &[T], b: &[T], f: impl Fn(f64, f64) -> f64) {
            let (a, b) = (&a[run.a..run.a + run.len], &b[run.b..run.b + run.len]);
            out.extend(a.iter().zip(b).map(|(x, y)| T::put(f(x.get(), y.get()))));
        }
        let plain = |run: &Run| run.step_a == 1 && run.step_b == 1;
        let value = |(x, y): (usize, usize)| dtype.quantize(f(a.get(x), b.get(y)));
        Ok(if dtype == DType::F32 {
            let mut out = buffer::<f32>(n, WHO)?;
            for run in runs {
                match (a, b) {
                    (Store::F32(a), Store::F32(b)) if plain(&run) => same(&mut out, run, a, b, &f),
                    _ => out.extend(run.pairs().map(|at| value(at) as f32)),
                }
            }
            Store::F32(out)
        } else {
            let mut out = buffer::<f64>(n, WHO)?;
            for run in runs {
                match (a, b) {
                    (Store::F64(a), Store::F64(b)) if plain(&run) && dtype == DType::F64 => same(&mut out, run, a, b, &f),
                    _ => out.extend(run.pairs().map(value)),
                }
            }
            Store::F64(out)
        })
    }
}

/// Zeros for a gradient.
pub(super) fn gradient(n: usize) -> Result<Vec<f64>, String> {
    zeros(n, WHO)
}

/// A buffer of doubles from `n` values.
pub(super) fn doubles(n: usize, values: impl Iterator<Item = f64>) -> Result<Vec<f64>, String> {
    collect(n, values, WHO)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_f32_element_takes_four_bytes() {
        for (dtype, bytes) in [(DType::F32, 4), (DType::F64, 8), (DType::I32, 8), (DType::BF16, 8)] {
            let store = Store::collect(dtype, 100, (0..100).map(f64::from)).unwrap();
            assert_eq!(store.element_width(), bytes);
            assert_eq!(Store::width(dtype), bytes);
            assert_eq!(each!(&store, data => std::mem::size_of_val(&data[..])), 100 * bytes, "{}", dtype.name());
            assert_eq!(each!(&store, data => data.capacity()), 100);
        }
    }
}
