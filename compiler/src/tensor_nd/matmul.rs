//! The product of two matrices and its gradients.

use super::store::{each, Element, Store};
use super::DType;

/// Where the matrices of one product start, and their sizes: `a` is m x k and
/// `b` is k x n.
#[derive(Clone, Copy)]
pub(super) struct Product {
    pub a: usize,
    pub b: usize,
    pub out: usize,
    pub m: usize,
    pub k: usize,
    pub n: usize,
}

/// Columns whose sums are made together when the result has no room for them.
const BLOCK: usize = 1024;

/// The product `at` of `a` and `b`, into zeros. Each element sums its products
/// as doubles in ascending order, whatever the storage, and rounds once.
pub(super) fn multiply(dtype: DType, a: &Store, b: &Store, out: &mut Store, at: Product) {
    each!(b, b => match out {
        Store::F64(out) => {
            // The sums fit in the result itself.
            for i in 0..at.m {
                let row = &mut out[at.out + i * at.n..][..at.n];
                add_products(a, b, at, i, 0, row);
                for o in row.iter_mut() {
                    *o = dtype.quantize(*o);
                }
            }
        }
        Store::F32(out) => {
            let mut sums = [0.0f64; BLOCK];
            for i in 0..at.m {
                let row = &mut out[at.out + i * at.n..][..at.n];
                for (block, part) in row.chunks_mut(BLOCK).enumerate() {
                    let sums = &mut sums[..part.len()];
                    sums.fill(0.0);
                    add_products(a, b, at, i, block * BLOCK, sums);
                    for (o, &s) in part.iter_mut().zip(sums.iter()) {
                        *o = s as f32;
                    }
                }
            }
        }
    })
}

/// Adds the products of row `i` of `a` with the columns of `b` from `from` on.
/// The inner loop walks a row of `b` and the sums, both contiguous.
fn add_products<B: Element>(a: &Store, b: &[B], at: Product, i: usize, from: usize, sums: &mut [f64]) {
    for p in 0..at.k {
        let x = a.get(at.a + i * at.k + p);
        let row = &b[at.b + p * at.n + from..][..sums.len()];
        for (sum, y) in sums.iter_mut().zip(row) {
            *sum += x * y.get();
        }
    }
}

/// Adds the gradients of the product `at` to those of `a` and `b`.
pub(super) fn add_gradients(a: &Store, b: &Store, out: &[f64], at: Product, ga: &mut [f64], gb: &mut [f64]) {
    let Product { m, k, n, .. } = at;
    let out = &out[at.out..][..m * n];
    each!(b, b => for i in 0..m {
        for p in 0..k {
            let mut s = 0.0;
            for j in 0..n {
                s += out[i * n + j] * b[at.b + p * n + j].get();
            }
            ga[at.a + i * k + p] += s;
        }
    });
    each!(a, a => for p in 0..k {
        for j in 0..n {
            let mut s = 0.0;
            for i in 0..m {
                s += a[at.a + i * k + p].get() * out[i * n + j];
            }
            gb[at.b + p * n + j] += s;
        }
    });
}
