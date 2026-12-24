//! One level of inlining for recursive functions on raw integers.
//!
//! LLVM does not inline a function into itself. It can turn one of the calls in
//! `fib(n - 1) + fib(n - 2)` into a loop, but only for a `+` that wraps, and the
//! checked `+` must raise an error at the same place as the source. So the worker
//! gets a twin: each calls the other, and LLVM inlines the twin.

/// Above this many lines of IR, a copy costs more than the calls it saves.
const MAX_LINES: usize = 80;

/// `def`, the definition of `sym`, together with its twin. None when the function
/// calls itself less than twice, when a loop would do, or when it is large.
pub(super) fn with_twin(sym: &str, def: &str) -> Option<String> {
    let call = format!("call fastcc i64 @{sym}(");
    if def.matches(&call).count() < 2 || def.lines().count() > MAX_LINES || def.contains("noinline") {
        return None;
    }
    let twin_call = format!("call fastcc i64 @{sym}.twin(");
    let outer = def.replace(&call, &twin_call);
    let twin = def
        .replacen(&format!("@{sym}("), &format!("@{sym}.twin("), 1)
        .replacen(") uwtable", ") alwaysinline uwtable", 1);
    Some(outer + &twin)
}
