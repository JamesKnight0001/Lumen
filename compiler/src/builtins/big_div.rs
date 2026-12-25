//! Division of big integers and their change to and from hexadecimal digits,
//! nine decimal digits ("limbs") at a time. `lumen_rt/big_div.c` has the same
//! steps.

use super::big_mul::{digits, limbs, LIMB};

/// `x *= by`, returning the limb that no longer fits.
fn scale(x: &mut [u32], by: u32) -> u32 {
    let mut carry = 0u64;
    for limb in x {
        let t = u64::from(*limb) * u64::from(by) + carry;
        carry = t / u64::from(LIMB);
        *limb = (t % u64::from(LIMB)) as u32;
    }
    carry as u32
}

/// `x /= by`, returning the rest.
fn divide_short(x: &mut [u32], by: u32) -> u32 {
    let mut rest = 0u64;
    for limb in x.iter_mut().rev() {
        let t = rest * u64::from(LIMB) + u64::from(*limb);
        *limb = (t / u64::from(by)) as u32;
        rest = t % u64::from(by);
    }
    rest as u32
}

/// `x -= by * y`, where `x` has one limb more than `y`. True if the result is
/// below zero; `x` is then too large by one step of the limb after it.
fn take_product(x: &mut [u32], y: &[u32], by: u64) -> bool {
    let base = u64::from(LIMB);
    let mut carry = 0u64;
    for (limb, &d) in x.iter_mut().zip(y) {
        let t = by * u64::from(d) + carry;
        let low = (t % base) as u32;
        carry = t / base;
        if *limb < low {
            *limb += LIMB - low;
            carry += 1;
        } else {
            *limb -= low;
        }
    }
    let top = &mut x[y.len()];
    let below = u64::from(*top) < carry;
    *top = if below { (u64::from(*top) + base - carry) as u32 } else { *top - carry as u32 };
    below
}

/// `x += y`, dropping what does not fit.
fn put_back(x: &mut [u32], y: &[u32]) {
    let mut carry = 0;
    for (i, limb) in x.iter_mut().enumerate() {
        let t = *limb + carry + y.get(i).copied().unwrap_or(0);
        carry = u32::from(t >= LIMB);
        *limb = t - carry * LIMB;
    }
}

/// The quotient; the rest stays in `x`. The highest limb of `y` is not 0.
fn divide(x: &mut Vec<u32>, y: &mut [u32]) -> Vec<u32> {
    let n = y.len();
    if x.len() < n {
        return vec![0];
    }
    if n == 1 {
        let rest = divide_short(x, y[0]);
        return std::mem::replace(x, vec![rest]);
    }
    // Long division as in Knuth, volume 2, 4.3.1, algorithm D: with a high
    // first limb of `y`, each guess is at most one too large.
    let base = u64::from(LIMB);
    let by = LIMB / (y[n - 1] + 1);
    scale(y, by);
    let top = scale(x, by);
    x.push(top);
    let mut quotient = vec![0; x.len() - n];
    for j in (0..quotient.len()).rev() {
        let head = u64::from(x[j + n]) * base + u64::from(x[j + n - 1]);
        let first = u64::from(y[n - 1]);
        let (mut guess, mut rest) = (head / first, head % first);
        while guess >= base || guess * u64::from(y[n - 2]) > rest * base + u64::from(x[j + n - 2]) {
            guess -= 1;
            rest += first;
            if rest >= base {
                break;
            }
        }
        let part = &mut x[j..=j + n];
        if take_product(part, y, guess) {
            guess -= 1;
            put_back(part, y);
        }
        quotient[j] = guess as u32;
    }
    x.truncate(n);
    divide_short(x, by);
    quotient
}

/// Quotient and rest of two numbers without leading zeros.
pub(super) fn l1_mag_divmod(a: &[u8], b: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    if b == [0] {
        return Err("bigint: division by zero".into());
    }
    let (mut x, mut y) = (limbs(a), limbs(b));
    let quotient = divide(&mut x, &mut y);
    Ok((digits(&quotient), digits(&x)))
}

/// `x = x * by + more` in limbs of any base.
fn grow(x: &mut Vec<u32>, base: u64, by: u64, more: u32) {
    let mut carry = u64::from(more);
    for limb in x.iter_mut() {
        let t = u64::from(*limb) * by + carry;
        *limb = (t % base) as u32;
        carry = t / base;
    }
    while carry > 0 {
        x.push((carry % base) as u32);
        carry /= base;
    }
}

const HEX_LIMB: u64 = 1 << 32;

/// The decimal digits of a number in hexadecimal digits; other characters are
/// left out.
pub(super) fn from_hex_digits(hex: &str) -> Vec<u8> {
    let values: Vec<u32> = hex.chars().filter_map(|c| c.to_digit(16)).collect();
    let mut x = Vec::new();
    let first = values.len() % 8;
    let (head, tail) = values.split_at(first);
    for part in std::iter::once(head).chain(tail.chunks(8)) {
        let limb = part.iter().fold(0, |v, d| v << 4 | d);
        grow(&mut x, u64::from(LIMB), HEX_LIMB, limb);
    }
    digits(&x)
}

/// The hexadecimal digits of a number in decimal digits.
pub(super) fn to_hex_digits(a: &[u8]) -> String {
    let mut x = Vec::new();
    for &limb in limbs(a).iter().rev() {
        grow(&mut x, HEX_LIMB, u64::from(LIMB), limb);
    }
    let text: String = x.iter().rev().map(|limb| format!("{limb:08x}")).collect();
    let digits = text.trim_start_matches('0');
    if digits.is_empty() { "0".into() } else { digits.into() }
}

#[cfg(test)]
mod tests {
    use super::super::big_mul::l1_mag_mul;
    use super::super::numbers::l1_mag_add;
    use super::{from_hex_digits, l1_mag_divmod, to_hex_digits};

    fn number(seed: &mut u64, len: usize) -> Vec<u8> {
        let mut next = || {
            *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (*seed >> 33) as u8
        };
        // Runs of 0 and 9 reach the guesses that are too large.
        let kind = next() % 3;
        let mut out: Vec<u8> = (0..len)
            .map(|_| match kind {
                0 => next() % 10,
                1 => 9 * (next() % 2),
                _ => 9 - u8::from(next() % 9 == 0) * 9,
            })
            .collect();
        out[0] = 1 + next() % 9;
        out
    }

    #[test]
    fn quotient_times_divisor_plus_rest_gives_the_number() {
        let mut seed = 7;
        for a_len in [1, 5, 9, 10, 18, 19, 40, 90, 200] {
            for b_len in [1, 2, 9, 10, 18, 27, 28, 60, 150] {
                for _ in 0..40 {
                    let (a, b) = (number(&mut seed, a_len), number(&mut seed, b_len));
                    let (q, r) = l1_mag_divmod(&a, &b).unwrap();
                    assert_eq!(l1_mag_add(&l1_mag_mul(&q, &b), &r), a, "{a:?} / {b:?}");
                    assert!((r.len(), &r) < (b.len(), &b), "{a:?} / {b:?}: rest {r:?}");
                }
            }
        }
    }

    #[test]
    fn hexadecimal_digits_and_back() {
        assert_eq!(to_hex_digits(&[0]), "0");
        assert_eq!(to_hex_digits(&[2, 5, 6]), "100");
        assert_eq!(from_hex_digits("000"), [0]);
        assert_eq!(from_hex_digits("ff"), [2, 5, 5]);
        let mut seed = 3;
        for len in [1, 8, 9, 10, 77, 300] {
            let a = number(&mut seed, len);
            assert_eq!(from_hex_digits(&to_hex_digits(&a)), a);
        }
    }
}
