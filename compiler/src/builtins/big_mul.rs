//! Multiplication of big integers. The digits are taken nine at a time
//! ("limbs", the lowest first). Long numbers are split in halves (Karatsuba),
//! so a million digits take a fraction of a second. `lumen_rt/big_mul.c` has
//! the same steps.

pub(super) const LIMB: u32 = 1_000_000_000;
const LIMB_DIGITS: usize = 9;
/// Limbs from which splitting pays.
const SPLIT: usize = 40;

/// `out = a * b`; `out` has `a.len() + b.len()` limbs.
fn mul_short(out: &mut [u32], a: &[u32], b: &[u32]) {
    out.fill(0);
    for (i, &x) in a.iter().enumerate() {
        let mut carry = 0u64;
        let row = &mut out[i..=i + b.len()];
        for (o, &y) in row.iter_mut().zip(b) {
            let t = u64::from(x) * u64::from(y) + u64::from(*o) + carry;
            carry = t / u64::from(LIMB);
            *o = (t % u64::from(LIMB)) as u32;
        }
        row[b.len()] = carry as u32;
    }
}

/// `out += a`; the sum fits in `out`.
fn add_to(out: &mut [u32], a: &[u32]) {
    let mut carry = 0;
    for (i, o) in out.iter_mut().enumerate() {
        if i >= a.len() && carry == 0 {
            break;
        }
        let t = *o + carry + a.get(i).copied().unwrap_or(0);
        carry = u32::from(t >= LIMB);
        *o = t - carry * LIMB;
    }
}

/// `out -= a`; `a` is not larger than `out`.
fn take_from(out: &mut [u32], a: &[u32]) {
    let mut borrow = 0;
    for (i, o) in out.iter_mut().enumerate() {
        if i >= a.len() && borrow == 0 {
            break;
        }
        let t = a.get(i).copied().unwrap_or(0) + borrow;
        borrow = u32::from(*o < t);
        *o = *o + borrow * LIMB - t;
    }
}

/// `a[low..] + a[..low]`, one limb longer than the high half.
fn halves_sum(a: &[u32], low: usize) -> Vec<u32> {
    let mut sum = Vec::with_capacity(a.len() - low + 1);
    sum.extend_from_slice(&a[low..]);
    sum.push(0);
    add_to(&mut sum, &a[..low]);
    sum
}

/// `out = a * b`, both of the same length.
fn mul_even(out: &mut [u32], a: &[u32], b: &[u32]) {
    if a.len() < SPLIT {
        return mul_short(out, a, b);
    }
    let low = a.len() / 2;
    let (sa, sb) = (halves_sum(a, low), halves_sum(b, low));
    let mut mid = vec![0; 2 * sa.len()];
    mul_even(&mut mid, &sa, &sb);
    let (lows, highs) = out.split_at_mut(2 * low);
    mul_even(lows, &a[..low], &b[..low]);
    mul_even(highs, &a[low..], &b[low..]);
    take_from(&mut mid, lows);
    take_from(&mut mid, highs);
    let used = mid.iter().rposition(|&d| d != 0).map_or(0, |p| p + 1);
    add_to(&mut out[low..], &mid[..used]);
}

/// `out = a * b` for any lengths.
fn mul_any(out: &mut [u32], a: &[u32], b: &[u32]) {
    if a.len() < b.len() {
        return mul_any(out, b, a);
    }
    if b.len() < SPLIT {
        return mul_short(out, a, b);
    }
    out.fill(0);
    let mut part = vec![0; 2 * b.len()];
    for (i, chunk) in a.chunks(b.len()).enumerate() {
        let part = &mut part[..chunk.len() + b.len()];
        if chunk.len() == b.len() {
            mul_even(part, chunk, b);
        } else {
            mul_any(part, b, chunk);
        }
        add_to(&mut out[i * b.len()..], part);
    }
}

pub(super) fn limbs(digits: &[u8]) -> Vec<u32> {
    digits
        .rchunks(LIMB_DIGITS)
        .map(|c| c.iter().fold(0, |v, &d| v * 10 + u32::from(d)))
        .collect()
}

/// The product of two numbers without leading zeros. A digit is 0 to 9, the
/// highest comes first.
pub(super) fn l1_mag_mul(a: &[u8], b: &[u8]) -> Vec<u8> {
    let (x, y) = (limbs(a), limbs(b));
    let mut z = vec![0; x.len() + y.len()];
    mul_any(&mut z, &x, &y);
    digits(&z)
}

/// The digits of a number, without leading zeros.
pub(super) fn digits(limbs: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(limbs.len() * LIMB_DIGITS);
    for &limb in limbs.iter().rev() {
        let mut unit = LIMB / 10;
        while unit > 0 {
            out.push((limb / unit % 10) as u8);
            unit /= 10;
        }
    }
    match out.iter().position(|&d| d != 0) {
        Some(zeros) => out.drain(..zeros),
        None => return vec![0],
    };
    out
}

#[cfg(test)]
mod tests {
    use super::l1_mag_mul;

    /// Digit by digit, as in school.
    fn by_hand(a: &[u8], b: &[u8]) -> Vec<u8> {
        let mut acc = vec![0u32; a.len() + b.len()];
        for (i, &x) in a.iter().enumerate() {
            for (j, &y) in b.iter().enumerate() {
                acc[i + j + 1] += u32::from(x) * u32::from(y);
            }
        }
        for i in (1..acc.len()).rev() {
            acc[i - 1] += acc[i] / 10;
            acc[i] %= 10;
        }
        let z = acc.iter().position(|&d| d != 0).unwrap_or(acc.len() - 1);
        acc[z..].iter().map(|&d| d as u8).collect()
    }

    fn digits(len: usize, seed: &mut u64, nines: bool) -> Vec<u8> {
        let mut out: Vec<u8> = (0..len)
            .map(|_| {
                *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                if nines { 9 } else { (*seed >> 33) as u8 % 10 }
            })
            .collect();
        if out[0] == 0 {
            out[0] = 1;
        }
        out
    }

    #[test]
    fn products_of_every_shape_match_the_school_method() {
        let mut seed = 7;
        let lengths = [1, 2, 8, 9, 10, 18, 19, 350, 359, 360, 361, 369, 720, 729, 1500, 3700];
        for &la in &lengths {
            for &lb in &lengths {
                for nines in [false, true] {
                    let (a, b) = (digits(la, &mut seed, nines), digits(lb, &mut seed, nines));
                    assert_eq!(l1_mag_mul(&a, &b), by_hand(&a, &b), "{la} by {lb} digits, nines: {nines}");
                }
            }
        }
        assert_eq!(l1_mag_mul(&[0], &digits(500, &mut seed, false)), [0]);
        assert_eq!(l1_mag_mul(&digits(5, &mut seed, false), &[0]), [0]);
    }
}
