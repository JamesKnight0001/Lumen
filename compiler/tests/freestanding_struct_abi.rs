//! Freestanding code calls C functions that take and return structs by value
//! (COMPAT-17), directly and through function pointers, and C calls exported
//! Lumen functions that do (COMPAT-21). The IR is compiled for the host and linked to a C program, so
//! the check needs no emulator.

use std::process::Command;

const PROGRAM: &str = r#"
repr(C) struct Small:
    a: i32
    b: i32
repr(C) struct Large:
    a: i64
    b: i64
    c: i64
repr(C) struct Pair:
    x: f64
    y: f32
repr(C) union Due:
    quad: i64
    low: u32
extern "ABI" from "":
    fn give_small(k: i32) -> Small
    fn take_small(s: Small, k: i32) -> i64
    fn give_large(k: i64) -> Large
    fn clobber_large(l: Large) -> i64
    fn take_due(d: Due) -> i64
    fn small_giver() -> fn(i32) -> Small
    fn large_taker() -> fn(i64, Large) -> i64
    fn large_giver() -> fn(i64) -> Large
    fn halver() -> fn(f32) -> f32
    fn call_back(f: fn(Small, i64) -> Large) -> i64
    fn to_i64(x: f32) -> i64
impl Small:
    fn swapped(self) -> Small:
        let r: Small = zeroed()
        r.a = self.b
        r.b = self.a
        return r
fn make_large(k: i64) -> Large:
    let l: Large = zeroed()
    l.a = k
    l.b = k + 1
    l.c = k + 2
    return l
fn large_or_zero(k: i64) -> Large:
    if k > 0:
        return make_large(k)
    return zeroed()
extern "ABI" fn widen(s: Small, k: i64) -> Large:
    let l = make_large(k)
    l.a = s.a
    l.b = s.b
    return l
export extern "ABI" fn swap_small(s: Small) -> Small:
    return s.swapped()
export extern "ABI" fn sum_large(k: i32, l: Large, s: Small) -> i64:
    l.a = l.a + k
    return l.a + l.b * 10 + l.c * 100 + s.a * 1000 + s.b * 10000
export extern "ABI" fn next_large(l: Large) -> Large:
    let r = make_large(l.c + 1)
    return r
export extern "ABI" fn swap_pair(p: Pair, x: f64) -> Pair:
    let r: Pair = zeroed()
    r.x = x
    r.y = p.y
    return r
export extern "ABI" fn kernel_check(which: i32) -> i64:
    unsafe:
        if which == 4:
            let give = small_giver()
            let s = give(8)
            let take = large_taker()
            return take(s.a * 10 + s.b, make_large(1))
        if which == 5:
            let give = large_giver()
            let l: Large = give(2)
            return l.a + l.b * 10 + l.c * 100
        if which == 6:
            return call_back(&widen)
        if which == 7:
            let a = make_large(1)
            let b = make_large(5)
            let z = large_or_zero(0)
            let s: Small = zeroed()
            s.a = 3
            s.b = 4
            let t = s.swapped()
            return a.a + b.a * 10 + z.c * 100 + t.a * 1000 + s.a * 10000
        if which == 8:
            let half = halver()
            return to_i64(half(9.0 as f32))
        if which == 0:
            let s = give_small(7)
            return s.a * 10 + s.b
        if which == 1:
            let s: Small = give_small(1)
            return take_small(s, 3)
        if which == 2:
            let l: Large = give_large(4)
            let sum = clobber_large(l)
            return sum + l.a
        let d: Due = zeroed()
        d.quad = 1234567890123
        return take_due(d)
fn entry() -> i64:
    return 0
# The Windows target needs one.
export fn DriverEntry(driver: ptr, path: ptr) -> i32:
    return 0
"#;

const C_PROGRAM: &str = r#"
#include <stdint.h>
#include <stdio.h>
typedef struct { int32_t a, b; } Small; typedef struct { int64_t a, b, c; } Large; typedef union { int64_t quad; uint32_t low; } Due; typedef struct { double x; float y; } Pair;
Small give_small(int32_t k) { Small r = {k, k + 1}; return r; }
int64_t take_small(Small s, int32_t k) { return (int64_t)s.a * 100 + s.b * 10 + k; }
Large give_large(int64_t k) { Large r = {k, k * 2, k * 3}; return r; }
int64_t clobber_large(Large l) { int64_t s = l.a + l.b * 10 + l.c * 100; l.a = -1; return s; }
int64_t take_due(Due d) { return d.quad; }
static int64_t take_k_large(int64_t k, Large l) { return k * 1000 + l.a + l.b * 10 + l.c * 100; }
static float half(float x) { return x / 2; }
typedef Small SmallGiver(int32_t); typedef int64_t LargeTaker(int64_t, Large); typedef Large LargeGiver(int64_t); typedef float Halver(float);
SmallGiver *small_giver(void) { return give_small; }
LargeTaker *large_taker(void) { return take_k_large; }
LargeGiver *large_giver(void) { return give_large; }
Halver *halver(void) { return half; }
int64_t to_i64(float x) { return (int64_t)(x * 10); }
int64_t call_back(Large (*f)(Small, int64_t)) { Small s = {6, 7}; Large l = f(s, 50); return l.a + l.b * 10 + l.c * 100; }
int64_t kernel_check(int32_t which);
Small swap_small(Small s);
int64_t sum_large(int32_t k, Large l, Small s);
Large next_large(Large l);
Pair swap_pair(Pair p, double x);
int main(void) {
    for (int i = 0; i < 9; i++) printf("%lld\n", (long long)kernel_check(i));
    Small s = swap_small((Small){1, -2});
    Large l = {1, 2, 3};
    int64_t sum = sum_large(5, l, s);
    Large n = next_large(l);
    Pair p = swap_pair((Pair){1.5, 2.5f}, 7.25);
    printf("%d %d\n%lld %lld\n%lld %lld %lld\n%.2f %.2f\n", s.a, s.b, (long long)sum, (long long)l.a,
           (long long)n.a, (long long)n.b, (long long)n.c, p.x, p.y);
}
"#;

const EXPECTED: &str = "78
123
1288
1234567890123
89321
642
5276
34051
45
-2 1
8326 1
4 5 6
7.25 2.50
";

fn emit(source: &str, target: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(["emit", source, "--kind", "freestanding", "--target", target])
        .output()
        .unwrap()
}

#[test]
fn freestanding_code_and_c_agree_on_structs_by_value() {
    if !cfg!(target_arch = "x86_64") || Command::new("gcc").arg("--version").output().is_err() {
        eprintln!("SKIP freestanding_struct_abi: needs an x86-64 host and gcc");
        return;
    }
    let Some(clang) = lumenc::llvm::find_clang() else {
        eprintln!("SKIP freestanding_struct_abi: clang not found");
        return;
    };
    // A function pointer uses the default ABI of the target.
    let (abi, target, host) = if cfg!(windows) {
        ("win64", "x86_64-pc-windows-msvc", "x86_64-pc-windows-gnu")
    } else {
        ("sysv64", "x86_64-unknown-none", "x86_64-unknown-linux-gnu")
    };
    let dir = std::env::temp_dir().join(format!("lumen_freestanding_struct_abi_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = |name: &str| dir.join(name).to_string_lossy().into_owned();
    std::fs::write(file("kernel.lm"), PROGRAM.replace("ABI", abi)).unwrap();
    std::fs::write(file("main.c"), C_PROGRAM).unwrap();
    let ir = emit(&file("kernel.lm"), target);
    assert!(ir.status.success(), "{}", String::from_utf8_lossy(&ir.stderr));
    std::fs::write(file("kernel.ll"), &ir.stdout).unwrap();

    let exe = file(&format!("check{}", std::env::consts::EXE_SUFFIX));
    for opt in ["-O0", "-O2"] {
        let object = Command::new(&clang.program)
            .args(["-target", host, "-Wno-override-module", "-fPIC", opt, "-c"])
            .args([file("kernel.ll"), "-o".into(), file("kernel.o")])
            .output()
            .unwrap();
        assert!(object.status.success(), "clang: {}", String::from_utf8_lossy(&object.stderr));
        let link = Command::new("gcc")
            .args(["-O2".into(), file("main.c"), file("kernel.o"), "-o".into(), exe.clone()])
            .output()
            .unwrap();
        assert!(link.status.success(), "gcc: {}", String::from_utf8_lossy(&link.stderr));
        let run = Command::new(&exe).output().unwrap();
        let out = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(out, EXPECTED, "{opt}");
    }

    // A target without struct rules says so instead of passing an address.
    std::fs::write(file("plain.lm"), PROGRAM.replace("ABI", "C")).unwrap();
    let refused = emit(&file("plain.lm"), "i686-unknown-none");
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(message.contains("pass a pointer instead (`*Small`)"), "{message}");
    let _ = std::fs::remove_dir_all(&dir);
}
