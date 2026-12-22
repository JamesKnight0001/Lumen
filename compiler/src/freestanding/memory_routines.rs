//! The memory routines LLVM may call by name, for programs with no C library.
//!
//! LLVM turns a large `zeroed()` or `mem.zero` into a call to `memset`, and may
//! use `memcpy` or `memmove` the same way. Definitions are weak, so a kernel
//! that links its own versions uses those.

/// Keeps LLVM from turning a loop back into a call to the routine it is in, or
/// into any other C library function.
pub(super) const NO_BUILTINS: &str = " \"no-builtins\"";

/// The routines as IR, without the names in `defined`. `int` is the integer
/// type as wide as a pointer.
pub(super) fn memory_routines(int: &str, defined: &dyn Fn(&str) -> bool) -> String {
    let attrs = NO_BUILTINS;
    let mut out = String::new();
    if !defined("memset") {
        out.push_str(&format!(
            "define weak ptr @memset(ptr %to, i32 %c, {int} %n){attrs} {{
entry:
  %byte = trunc i32 %c to i8
  %none = icmp eq {int} %n, 0
  br i1 %none, label %done, label %next
next:
  %i = phi {int} [ 0, %entry ], [ %i1, %next ]
  %p = getelementptr i8, ptr %to, {int} %i
  store i8 %byte, ptr %p, align 1
  %i1 = add {int} %i, 1
  %end = icmp eq {int} %i1, %n
  br i1 %end, label %done, label %next
done:
  ret ptr %to
}}

"
        ));
    }
    // `memcpy` also handles overlap, so both names share one body.
    for name in ["memcpy", "memmove"] {
        if defined(name) {
            continue;
        }
        out.push_str(&format!(
            "define weak ptr @{name}(ptr %to, ptr %src, {int} %n){attrs} {{
entry:
  %none = icmp eq {int} %n, 0
  br i1 %none, label %done, label %pick
pick:
  %below = icmp ule ptr %to, %src
  br i1 %below, label %up, label %down
up:
  %i = phi {int} [ 0, %pick ], [ %i1, %up ]
  %us = getelementptr i8, ptr %src, {int} %i
  %ub = load i8, ptr %us, align 1
  %ut = getelementptr i8, ptr %to, {int} %i
  store i8 %ub, ptr %ut, align 1
  %i1 = add {int} %i, 1
  %uend = icmp eq {int} %i1, %n
  br i1 %uend, label %done, label %up
down:
  %j = phi {int} [ %n, %pick ], [ %j1, %down ]
  %j1 = sub {int} %j, 1
  %ds = getelementptr i8, ptr %src, {int} %j1
  %db = load i8, ptr %ds, align 1
  %dt = getelementptr i8, ptr %to, {int} %j1
  store i8 %db, ptr %dt, align 1
  %dend = icmp eq {int} %j1, 0
  br i1 %dend, label %done, label %down
done:
  ret ptr %to
}}

"
        ));
    }
    out
}

/// 64-bit division for 32-bit x86, which has no instruction for it. LLVM calls
/// these four names. Dividing by zero raises the CPU's divide error (vector 0),
/// as the instruction does on x86-64.
pub(super) fn division_routines(defined: &dyn Fn(&str) -> bool) -> String {
    let attrs = NO_BUILTINS;
    let mut out = format!(
        "define internal i64 @fs.udivmod(i64 %n, i64 %d, i1 %want_rest){attrs} {{
entry:
  %zero = icmp eq i64 %d, 0
  br i1 %zero, label %trap, label %next
trap:
  call void asm sideeffect \"int $$0\", \"~{{memory}}\"()
  ret i64 0
next:
  %i = phi i32 [ 0, %entry ], [ %i1, %next ]
  %q = phi i64 [ %n, %entry ], [ %q2, %next ]
  %r = phi i64 [ 0, %entry ], [ %r2, %next ]
  %carry = icmp slt i64 %r, 0
  %top = lshr i64 %q, 63
  %rs = shl i64 %r, 1
  %r1 = or i64 %rs, %top
  %q1 = shl i64 %q, 1
  %ge = icmp uge i64 %r1, %d
  %take = or i1 %carry, %ge
  %less = sub i64 %r1, %d
  %r2 = select i1 %take, i64 %less, i64 %r1
  %bit = zext i1 %take to i64
  %q2 = or i64 %q1, %bit
  %i1 = add i32 %i, 1
  %end = icmp eq i32 %i1, 64
  br i1 %end, label %done, label %next
done:
  %v = select i1 %want_rest, i64 %r2, i64 %q2
  ret i64 %v
}}

"
    );
    for (name, rest) in [("__udivdi3", false), ("__umoddi3", true)] {
        if !defined(name) {
            out.push_str(&format!(
                "define weak i64 @{name}(i64 %n, i64 %d){attrs} {{
  %v = call i64 @fs.udivmod(i64 %n, i64 %d, i1 {rest})
  ret i64 %v
}}

"
            ));
        }
    }
    // The quotient is negative when the signs differ. The remainder has the
    // sign of the dividend.
    for (name, rest, sign) in [("__divdi3", false, "xor i64 %n, %d"), ("__moddi3", true, "or i64 %n, 0")] {
        if !defined(name) {
            out.push_str(&format!(
                "define weak i64 @{name}(i64 %n, i64 %d){attrs} {{
  %ns = ashr i64 %n, 63
  %nx = xor i64 %n, %ns
  %na = sub i64 %nx, %ns
  %ds = ashr i64 %d, 63
  %dx = xor i64 %d, %ds
  %da = sub i64 %dx, %ds
  %u = call i64 @fs.udivmod(i64 %na, i64 %da, i1 {rest})
  %sv = {sign}
  %s = ashr i64 %sv, 63
  %ux = xor i64 %u, %s
  %v = sub i64 %ux, %s
  ret i64 %v
}}

"
            ));
        }
    }
    out
}
