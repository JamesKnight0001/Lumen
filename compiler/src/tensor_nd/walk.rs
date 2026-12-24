//! Broadcasting: which elements of two operands make each element of a result.

/// A run of consecutive elements of the result. Element `i` of it comes from
/// `a + i * step_a` and `b + i * step_b`, and a step is 0 or 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Run {
    pub a: usize,
    pub b: usize,
    pub step_a: usize,
    pub step_b: usize,
    pub len: usize,
}

impl Run {
    /// The two positions of each element.
    pub fn pairs(self) -> impl Iterator<Item = (usize, usize)> {
        (0..self.len).map(move |i| (self.a + i * self.step_a, self.b + i * self.step_b))
    }
}

/// A dimension around a run.
struct Outer {
    at: usize,
    size: usize,
    stride_a: usize,
    stride_b: usize,
}

/// The runs of a result, in order.
pub(super) struct Walk {
    next: Option<Run>,
    /// The fastest dimension first.
    outer: Vec<Outer>,
}

impl Walk {
    /// `shape` is the broadcast shape of `a` and `b`.
    pub fn new(shape: &[usize], a: &[usize], b: &[usize]) -> Self {
        if shape.contains(&0) {
            return Walk { next: None, outer: Vec::new() };
        }
        let size_in = |operand: &[usize], k: usize| {
            (k + operand.len()).checked_sub(shape.len()).map_or(1, |at| operand[at])
        };
        let mut run = Run { a: 0, b: 0, step_a: 0, step_b: 0, len: 1 };
        let mut outer = Vec::new();
        let (mut all_a, mut all_b) = (1, 1);
        for (k, &size) in shape.iter().enumerate().rev() {
            let (size_a, size_b) = (size_in(a, k), size_in(b, k));
            let stride_a = if size_a > 1 { all_a } else { 0 };
            let stride_b = if size_b > 1 { all_b } else { 0 };
            all_a *= size_a;
            all_b *= size_b;
            if size == 1 {
                continue;
            }
            if run.len == 1 {
                run = Run { step_a: stride_a, step_b: stride_b, len: size, ..run };
            } else if outer.is_empty() && stride_a == run.step_a * run.len && stride_b == run.step_b * run.len {
                run.len *= size;
            } else {
                outer.push(Outer { at: 0, size, stride_a, stride_b });
            }
        }
        Walk { next: Some(run), outer }
    }
}

impl Iterator for Walk {
    type Item = Run;

    fn next(&mut self) -> Option<Run> {
        let current = self.next?;
        let mut run = current;
        self.next = None;
        for dimension in &mut self.outer {
            run.a += dimension.stride_a;
            run.b += dimension.stride_b;
            dimension.at += 1;
            if dimension.at < dimension.size {
                self.next = Some(run);
                break;
            }
            run.a -= dimension.stride_a * dimension.size;
            run.b -= dimension.stride_b * dimension.size;
            dimension.at = 0;
        }
        Some(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn positions(shape: &[usize], a: &[usize], b: &[usize]) -> Vec<(usize, usize)> {
        Walk::new(shape, a, b).flat_map(Run::pairs).collect()
    }

    /// The position in an operand, from the coordinates in the result.
    fn position(shape: &[usize], operand: &[usize], mut flat: usize) -> usize {
        let (mut at, mut stride) = (0, 1);
        for k in (0..shape.len()).rev() {
            let coordinate = flat % shape[k];
            flat /= shape[k];
            if k + operand.len() >= shape.len() {
                let size = operand[k + operand.len() - shape.len()];
                at += if size > 1 { coordinate * stride } else { 0 };
                stride *= size;
            }
        }
        at
    }

    #[test]
    fn each_element_comes_from_its_coordinates() {
        let cases: &[(&[usize], &[usize], &[usize])] = &[
            (&[], &[], &[]),
            (&[2, 3, 4], &[2, 3, 4], &[2, 3, 4]),
            (&[2, 3, 4], &[2, 3, 4], &[4]),
            (&[2, 3, 4], &[3, 1], &[2, 1, 4]),
            (&[2, 3, 4], &[2, 1, 1], &[2, 3, 4]),
            (&[2, 3, 4], &[], &[2, 3, 4]),
            (&[2, 1, 3, 1, 2], &[2, 1, 1, 1, 2], &[3, 1, 1]),
            (&[1, 1], &[1], &[1, 1]),
        ];
        for (shape, a, b) in cases {
            let n: usize = shape.iter().product();
            let expected: Vec<_> = (0..n).map(|i| (position(shape, a, i), position(shape, b, i))).collect();
            assert_eq!(positions(shape, a, b), expected, "{shape:?} from {a:?} and {b:?}");
        }
        assert_eq!(positions(&[0, 3], &[0, 3], &[1, 3]), []);
    }

    #[test]
    fn equal_shapes_are_one_run() {
        assert_eq!(Walk::new(&[2, 3, 4], &[2, 3, 4], &[2, 3, 4]).count(), 1);
        assert_eq!(Walk::new(&[2, 3, 4], &[2, 3, 4], &[1]).count(), 1);
        assert_eq!(Walk::new(&[2, 3, 4], &[2, 3, 4], &[4]).count(), 6);
    }
}
