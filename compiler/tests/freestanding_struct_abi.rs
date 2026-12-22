//! Freestanding code calls C functions that take and return structs by value
//! (COMPAT-17). The IR is compiled for the host and linked to a C program, so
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
repr(C) union Due:
    quad: i64
    low: u32
extern "ABI" from "c":
    fn give_small(k: i32) -> Small
    fn take_small(s: Small, k: i32) -> i64
    fn give_large(k: i64) -> Large
    fn clobber_large(l: Large) -> i64
    fn take_due(d: Due) -> i64
export extern "ABI" fn kernel_check(which: i32) -> i64:
    unsafe:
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
"#;

const C_PROGRAM: &str = r#"
#include <stdint.h>
#include <stdio.h>
typedef struct { int32_t a, b; } Small; typedef struct { int64_t a, b, c; } Large; typedef union { int64_t quad; uint32_t low; } Due;
Small give_small(int32_t k) { Small r = {k, k + 1}; return r; }
int64_t take_small(Small s, int32_t k) { return (int64_t)s.a * 100 + s.b * 10 + k; }
Large give_large(int64_t k) { Large r = {k, k * 2, k * 3}; return r; }
int64_t clobber_large(Large l) { int64_t s = l.a + l.b * 10 + l.c * 100; l.a = -1; return s; }
int64_t take_due(Due d) { return d.quad; }
int64_t kernel_check(int32_t which);
int main(void) { for (int i = 0; i < 4; i++) printf("%lld\n", (long long)kernel_check(i)); }
"#;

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
    let (abi, host) = if cfg!(windows) {
        ("win64", "x86_64-pc-windows-gnu")
    } else {
        ("sysv64", "x86_64-unknown-linux-gnu")
    };
    let dir = std::env::temp_dir().join(format!("lumen_freestanding_struct_abi_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = |name: &str| dir.join(name).to_string_lossy().into_owned();
    std::fs::write(file("kernel.lm"), PROGRAM.replace("ABI", abi)).unwrap();
    std::fs::write(file("main.c"), C_PROGRAM).unwrap();
    let ir = emit(&file("kernel.lm"), "x86_64-unknown-none");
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
        assert_eq!(out, "78\n123\n1288\n1234567890123\n", "{opt}");
    }

    // A target without struct rules says so instead of passing an address.
    std::fs::write(file("plain.lm"), PROGRAM.replace("ABI", "C")).unwrap();
    let refused = emit(&file("plain.lm"), "i686-unknown-none");
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(message.contains("pass a pointer instead (`*Small`)"), "{message}");
    let _ = std::fs::remove_dir_all(&dir);
}
