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
    let exe = dir.join(format!("structs{}", std::env::consts::EXE_SUFFIX));
    for no_opt in ["0", "1"] {
        let mut build = Command::new(env!("CARGO_BIN_EXE_lumen"));
        build.args(["build", "--backend", "llvm", "structs.lm", "-o"]).arg(&exe).current_dir(&dir);
        if no_opt == "1" {
            build.env("LUMEN_NO_OPT", "1");
        }
        let built = build.output().unwrap();
        assert!(built.status.success(), "build failed: {}", String::from_utf8_lossy(&built.stderr));
        let run = Command::new(&exe).current_dir(&dir).output().unwrap();
        assert!(run.status.success(), "exit {:?}: {}", run.status, String::from_utf8_lossy(&run.stderr));
        let out = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(out, "78\n123\n34.0\n1288\n903\n", "LUMEN_NO_OPT={no_opt}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
