//! Methods of lists that the interpreter and the VM share. The native ones are
//! in `lumen_rt/calls.c` and `lumen_rt/lists.c`.

use super::*;

/// `xs.pop()` and `xs.pop(i)`: takes an item out and returns it. Like `xs[i]`,
/// it counts from 0 and has no negative indexes.
pub(crate) fn pop(items: &RefCell<Vec<Value>>, index: Option<&Value>) -> Result<Value, String> {
    let mut items = items.borrow_mut();
    let at = match index {
        None => items.len().wrapping_sub(1),
        Some(Value::Int(i)) => usize::try_from(*i).unwrap_or(usize::MAX),
        Some(_) => return Err("list.pop: the index must be an integer".into()),
    };
    if items.is_empty() {
        return Err("pop from empty list".into());
    }
    if at >= items.len() {
        return Err("pop index out of range".into());
    }
    Ok(items.remove(at))
}
