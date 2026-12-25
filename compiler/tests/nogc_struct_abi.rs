//! `@nogc` code and C exchange structs by value (COMPAT-16).
//!
//! `tests/interop/struct_regs.py` compares signatures for every target. This
//! runs real calls on the host, in both directions.

use std::process::Command;

const C_LIBRARY: &str = r#"
#include <stdint.h>
#ifdef _WIN32
#define X __declspec(dllexport)
#else
#define X
#endif
typedef struct { int32_t a, b; } Small;
typedef struct { double a; int64_t b; } Mixed;
typedef struct { int64_t a, b, c; } Large;
X Small give_small(int32_t k) { Small r = {k, k + 1}; return r; }
X int64_t take_small(Small s, int32_t k) { return (int64_t)s.a * 100 + s.b * 10 + k; }
X Mixed double_mixed(Mixed m) { Mixed r = {m.a * 2, m.b * 2}; return r; }
X Large give_large(int64_t k) { Large r = {k, k * 2, k * 3}; return r; }
X int64_t clobber_large(Large l) { int64_t sum = l.a + l.b * 10 + l.c * 100; l.a = -1; return sum; }
X int64_t call_back(Small (*f)(Small, int32_t)) {
    Small s = {3, 4};
    Small r = f(s, 5);
    return (int64_t)r.a * 100 + r.b;
}
"#;

const PROGRAM: &str = r#"
repr(C) struct Small:
    a: i32
    b: i32
repr(C) struct Mixed:
    a: f64
    b: i64
repr(C) struct Large:
    a: i64
    b: i64
    c: i64
extern "C" from "LIBRARY":
    fn give_small(k: i32) -> Small
    fn take_small(s: Small, k: i32) -> i64
    fn double_mixed(m: Mixed) -> Mixed
    fn give_large(k: i64) -> Large
    fn clobber_large(l: Large) -> i64
    fn call_back(f: ptr) -> i64
@nogc
fn small_result() -> i32:
    unsafe:
        let s: Small = give_small(7)
        return s.a * 10 + s.b
@nogc
fn small_argument() -> i64:
    unsafe:
        let s: Small = zeroed()
        s.a = 1
        s.b = 2
        return take_small(s, 3)
@nogc
fn mixed_both_ways() -> f64:
    unsafe:
        let m: Mixed = zeroed()
        m.a = 1.5
        m.b = 2
        let r: Mixed = double_mixed(m)
        return r.a * 10.0 + r.b
@nogc
fn large_copy_is_the_callees() -> i64:
    unsafe:
        let l: Large = give_large(4)
        let sum = clobber_large(l)
        return sum + l.a
@nogc
fn swap_add(s: Small, k: i32) -> Small:
    unsafe:
        let r: Small = zeroed()
        r.a = s.b + k
        r.b = s.a
        return r
@nogc
fn callback() -> i64:
    unsafe:
        return call_back(&swap_add)
fn main():
    print(small_result())
    print(small_argument())
    print(mixed_both_ways())
    print(large_copy_is_the_callees())
    print(callback())
"#;

const CALLED_FROM_LUMEN: &str = r#"
repr(C) struct Pt:
    x: i32
    y: f64

repr(C) struct Big:
    a: i64
    b: i64
    c: f32

repr(C) struct Two:
    a: f32
    b: f32

@nogc
fn make(a: i32) -> Pt:
    unsafe:
        let p: Pt = zeroed()
        p.x = a
        p.y = 2.5
        return p

@nogc
fn total(p: Pt) -> f64:
    unsafe:
        return p.y * 2.0

@nogc
fn grow(b: Big, k: i64, on: bool, f: f32, s: i8, u: u16) -> Big:
    unsafe:
        let r: Big = b
        r.a = b.a + k
        if on:
            r.b = (u as i64) + (s as i64)
        r.c = f
        return r

@nogc
fn swap(t: Two) -> Two:
    unsafe:
        let r: Two = zeroed()
        r.a = t.b
        r.b = t.a
        return r

@nogc
fn wide(a: i128) -> i64:
    unsafe:
        return 1

impl Pt:
    @nogc
    fn norm(self) -> f64:
        unsafe:
            return self.y * 2.0
    @nogc
    fn moved(self, by: i32) -> Pt:
        unsafe:
            let r: Pt = zeroed()
            r.x = self.x + by
            r.y = self.y
            return r

let p = make(7)
print(p.x, p.y, total(p))
let big: Big = grow(cffi.cbuf(24), 40, true, 1.5, -3, 60000)
print(big.a, big.b, big.c)
let again = grow(big, 2, false, 0.25, 0, 0)
print(again.a, again.b, again.c, big.a)
let two: Two = cffi.cbuf(8)
two.a = 1.25
two.b = 9.5
let s = swap(two)
print(s.a, s.b, two.a)
let f = make
let q: Pt = f(3)
print(q.x)
try:
    print(wide(5))
catch e:
    print(e)
let c: Pt = cffi.cbuf(16)
c.x = 4
c.y = 1.5
print(c.x)
print(c.norm())
let d: Pt = c.moved(3)
print(d.x, d.y, c.x)
"#;

/// Build `structs.lm` in `dir` with the optimizer on and off, and run it.
fn build_and_expect(dir: &std::path::Path, expected: &str) {
    let exe = dir.join(format!("structs{}", std::env::consts::EXE_SUFFIX));
    for no_opt in ["0", "1"] {
        let mut build = Command::new(env!("CARGO_BIN_EXE_lumen"));
        build.args(["build", "--backend", "llvm", "structs.lm", "-o"]).arg(&exe).current_dir(dir);
        if no_opt == "1" {
            build.env("LUMEN_NO_OPT", "1");
        }
        let built = build.output().unwrap();
        assert!(built.status.success(), "build failed: {}", String::from_utf8_lossy(&built.stderr));
        let run = Command::new(&exe).env("LUMEN_GC_STRESS", "1").current_dir(dir).output().unwrap();
        assert!(run.status.success(), "exit {:?}: {}", run.status, String::from_utf8_lossy(&run.stderr));
        let out = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(out, expected, "LUMEN_NO_OPT={no_opt}");
    }
}

#[test]
fn nogc_code_and_c_agree_on_structs_by_value() {
    if Command::new("gcc").arg("--version").output().is_err()
        || lumenc::llvm::find_clang().is_none()
        || lumenc::llvm::find_lld().is_none()
    {
        eprintln!("SKIP nogc_struct_abi: gcc, clang and lld are needed");
        return;
    }
    let dir = std::env::temp_dir().join(format!("lumen_nogc_struct_abi_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let library = dir.join(if cfg!(windows) { "structs.dll" } else { "libstructs.so" });
    std::fs::write(dir.join("structs.c"), C_LIBRARY).unwrap();
    let cc = Command::new("gcc")
        .args(["-O2", "-shared", "-fPIC", "structs.c", "-o"])
        .arg(&library)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(cc.status.success(), "gcc failed: {}", String::from_utf8_lossy(&cc.stderr));

    let path = library.to_string_lossy().replace('\\', "/");
    std::fs::write(dir.join("structs.lm"), PROGRAM.replace("LIBRARY", &path)).unwrap();
    build_and_expect(&dir, "78\n123\n34.0\n1288\n903\n");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Ordinary code got `nil` from these calls, and the function never ran.
#[test]
fn ordinary_code_calls_nogc_functions_with_structs() {
    if lumenc::llvm::find_clang().is_none() || lumenc::llvm::find_lld().is_none() {
        eprintln!("SKIP nogc_struct_abi: clang and lld are needed");
        return;
    }
    let dir = std::env::temp_dir().join(format!("lumen_nogc_from_lumen_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("structs.lm"), CALLED_FROM_LUMEN).unwrap();
    build_and_expect(
        &dir,
        "7 2.5 5.0\n40 59997 1.5\n42 59997 0.25 40\n9.5 1.25 1.25\n3\n\
         @nogc function 'wide' can only be called from @nogc code: a type or calling convention in its \
         signature has no Lumen equivalent\n4\n3.0\n7 1.5 4\n",
    );
    let _ = std::fs::remove_dir_all(&dir);
}
