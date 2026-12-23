//! The order of values for `sort`, `sort_by`, `min`, `max` and heaps. The
//! native runtime has the same in `num_order` and `sort.c`.

use super::Value;
use std::cmp::Ordering;

/// The order of two numbers. It is exact, also between a large integer and a
/// float, and NaN comes after every other number.
fn numbers(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Some(x.cmp(y)),
        (Value::Float(x), Value::Float(y)) => {
            Some(x.partial_cmp(y).unwrap_or_else(|| x.is_nan().cmp(&y.is_nan())))
        }
        (Value::Int(x), Value::Float(y)) => Some(int_float(*x, *y)),
        (Value::Float(x), Value::Int(y)) => Some(int_float(*y, *x).reverse()),
        _ => None,
    }
}

fn int_float(x: i64, y: f64) -> Ordering {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if y.is_nan() || y >= LIMIT {
        return Ordering::Less;
    }
    if y < -LIMIT {
        return Ordering::Greater;
    }
    let whole = y as i64;
    let rest = y - whole as f64;
    x.cmp(&whole).then_with(|| 0.0.partial_cmp(&rest).unwrap_or(Ordering::Equal))
}

/// The order of two numbers or two strings.
pub(crate) fn compare(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
        _ => numbers(a, b),
    }
}

/// Sorts items by a key of each. It refuses keys that have no common order
/// before it moves an item: the sort of the standard library may panic when
/// the comparison is not a total order.
fn sort_records<T>(items: &mut [T], key: impl Fn(&T) -> &Value) -> Result<(), String> {
    let strings = items.iter().filter(|i| matches!(key(i), Value::Str(_))).count();
    let numbers = items.iter().filter(|i| matches!(key(i), Value::Int(_) | Value::Float(_))).count();
    if items.len() >= 2 && strings != items.len() && numbers != items.len() {
        return Err("sort requires all numbers or all strings".into());
    }
    items.sort_by(|a, b| compare(key(a), key(b)).unwrap_or(Ordering::Equal));
    Ok(())
}

pub(crate) fn sort(items: &mut [Value]) -> Result<(), String> {
    sort_records(items, |item| item)
}

/// Sorts pairs of a key and its item, and returns the items.
pub(crate) fn sort_by_key(mut pairs: Vec<(Value, Value)>) -> Result<Vec<Value>, String> {
    sort_records(&mut pairs, |(key, _)| key)?;
    Ok(pairs.into_iter().map(|(_, item)| item).collect())
}

/// `min(items)` and `max(items)`: the first of the smallest or largest items.
pub(crate) fn pick(name: &str, items: &[Value]) -> Result<Value, String> {
    let wanted = if name == "min" { Ordering::Less } else { Ordering::Greater };
    let nan = |v: &Value| matches!(v, Value::Float(x) if x.is_nan());
    let mut best = items.first().ok_or_else(|| format!("{name}() of empty list"))?;
    for item in &items[1..] {
        let order = match compare(item, best) {
            _ if nan(item) || nan(best) => None,
            None => super::num_of(item).partial_cmp(&super::num_of(best)),
            order => order,
        };
        if order == Some(wanted) {
            best = item;
        }
    }
    Ok(best.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_and_floats_have_one_exact_order() {
        let big = 9_007_199_254_740_992i64;
        let sorted = [
            Value::Float(f64::NEG_INFINITY),
            Value::Int(i64::MIN),
            Value::Float(-0.5),
            Value::Int(0),
            Value::Float(0.5),
            Value::Float(big as f64),
            Value::Int(big + 1),
            Value::Int(i64::MAX),
            Value::Float(9_223_372_036_854_775_808.0),
            Value::Float(f64::INFINITY),
            Value::Float(f64::NAN),
        ];
        for (i, a) in sorted.iter().enumerate() {
            for (j, b) in sorted.iter().enumerate() {
                assert_eq!(compare(a, b), Some(i.cmp(&j)), "items {i} and {j}");
            }
        }
    }
}
