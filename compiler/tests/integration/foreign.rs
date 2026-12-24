//! Calls to and from C.

use super::*;

#[test]
fn native_ffi_preserves_f32_width() {
    let prog = parse_program(concat!(
        "extern \"system\" from \"msvcrt\":\n",
        "    fn f32_fn(x: f32) -> f32\n",
        "    fn f64_fn(x: f64) -> f64\n",
        "fn main():\n",
        "    f32_fn(1.5)\n",
        "    f64_fn(1.5)\n",
    ))
    .unwrap();
    let asm = lumenc::codegen::Codegen::new().generate(&prog).unwrap();
    assert!(asm.contains("call lumen_ffi_argf32"));
    assert!(asm.contains("cvtss2sd xmm0, xmm0"));
}

#[test]
fn llvm_ffi_lowers_extern_c_and_system() {
    let prog = parse_program(concat!(
        "extern \"C\" from \"msvcrt.dll\":\n",
        "    fn strlen(s: str) -> i64\n",
        "    fn fabs(x: f64) -> f64\n",
        "    fn malloc(sz: i64) -> ptr\n",
        "    fn free(p: ptr)\n",
        "extern \"system\" from \"kernel32.dll\":\n",
        "    fn f32_mix(a: f32, b: i32) -> f32\n",
        "fn main():\n",
        "    let p = malloc(16)\n",
        "    free(p)\n",
        "    let n = strlen(\"abc\")\n",
        "    let d = fabs(-2.5)\n",
        "    let f = f32_mix(1.5, n)\n",
    ))
    .unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    assert!(ir.contains("declare ptr @malloc(i64)"));
    assert!(ir.contains("declare void @free(ptr)"));
    assert!(ir.contains("declare i64 @strlen(ptr)"));
    assert!(ir.contains("declare double @fabs(double)"));
    assert!(ir.contains("declare float @f32_mix(float, i32)"));
    assert!(ir.contains("call i64 @lumen_ffi_argf32"));
    assert!(ir.contains("call i64 @lumen_ffi_argdouble"));
    assert!(ir.contains("fpext float"));
}

#[cfg(windows)]
#[test]
fn cffi_last_error_reports_the_callees_win32_error() {
    // capture_os_error read GetLastError inside the thread-local access,
    // which on windows-gnu can clear the error first, so last_error() was 0.
    if std::process::Command::new("gcc").arg("--version").output().is_err() {
        eprintln!("SKIP cffi_last_error: gcc not found");
        return;
    }
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join(format!("lumen_last_error_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("le.c"), concat!(
        "#include <windows.h>\n",
        "__declspec(dllexport) int set_err(int code) { SetLastError((DWORD)code); return code; }\n",
    )).unwrap();
    let cc = std::process::Command::new("gcc")
        .args(["-shared", "le.c", "-o", "le.dll"]).current_dir(&dir).output().unwrap();
    assert!(cc.status.success(), "gcc failed: {}", String::from_utf8_lossy(&cc.stderr));
    let dll = dir.join("le.dll").to_string_lossy().replace('\\', "/");
    std::fs::write(dir.join("le.lm"), format!(
        "extern \"C\" from \"{dll}\":\n    fn set_err(code: i32) -> i32\n\n\
         fn main():\n    let r = set_err(37)\n    print(f\"{{r}} {{cffi.last_error()}}\")\n"
    )).unwrap();
    for (engine, strict) in [("--interp", "0"), ("--vm", "1")] {
        let out = std::process::Command::new(lumen)
            .args(["run", engine, "le.lm"])
            .env("LUMEN_VM_STRICT", strict)
            .env("LUMEN_RUN_NATIVE", "0")
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{engine}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "37 37", "{engine}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn typed_pointers_run_on_the_strict_vm() {
    // The strict VM rejected `*p`, `*p = v` and typed field and index access
    // through `*T`, so systems code needed --allow-fallback.
    let src = concat!(
        "repr(C) struct Node:\n    val: i64\n    next: *Node\n    w: [f32; 2]\n\n",
        "fn total(n: *Node) -> i64:\n",
        "    mut sum = 0\n",
        "    mut cur: *Node = n\n",
        "    while cur != mem.null():\n",
        "        sum += cur.val\n",
        "        cur = cur.next\n",
        "    return sum\n\n",
        "fn main():\n",
        "    unsafe:\n",
        "        let ip: *i32 = mem.alloc(sizeof(i32) * 3)\n",
        "    *ip = 40\n",
        "    *ip += 2\n",
        "    ip[1] = -7\n",
        "    ip[2] = ip[1] * 2\n",
        "    let a: *Node = mem.alloc(sizeof(Node))\n",
        "    let b: *Node = mem.alloc(sizeof(Node))\n",
        "    a.val = 5\n    a.next = b\n    b.val = 37\n    b.next = mem.null()\n",
        "    a.w[1] = 2.5\n",
        "    let pp: **i32 = mem.alloc(sizeof(*i32))\n",
        "    *pp = ip\n",
        "    **pp += 100\n",
        "    for i in 0..2:\n",
        "        ip[i] = ip[i] + i\n",
        "    print(f\"{*ip} {ip[1]} {ip[2]} {total(a)} {a.next.val} {a.w[1]}\")\n",
        "    mem.free(pp)\n    mem.free(b)\n    mem.free(a)\n    mem.free(ip)\n",
    );
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join(format!("lumen_vm_typed_ptr_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("typed_ptr.lm");
    std::fs::write(&file, src).unwrap();
    let mut outs = Vec::new();
    for (engine, strict) in [("--interp", "0"), ("--vm", "1")] {
        for no_opt in ["0", "1"] {
            let out = std::process::Command::new(lumen)
                .args(["run", engine, &file.to_string_lossy()])
                .env("LUMEN_VM_STRICT", strict)
                .env("LUMEN_RUN_NATIVE", "0")
                .env("LUMEN_NO_OPT", no_opt)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{engine} (LUMEN_NO_OPT={no_opt}) failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            outs.push(String::from_utf8_lossy(&out.stdout).replace('\r', ""));
        }
    }
    for o in &outs {
        assert_eq!(o.trim(), "142 -6 -14 42 37 2.5");
    }

    // An untyped pointer still gets the explanation, not a VM limitation.
    std::fs::write(&file, "fn main():\n    let p = mem.alloc(8)\n    *p = 1\n").unwrap();
    let out = std::process::Command::new(lumen)
        .args(["run", "--vm", &file.to_string_lossy()])
        .env("LUMEN_VM_STRICT", "1")
        .env("LUMEN_RUN_NATIVE", "0")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(err.contains("requires a typed pointer (*T)"), "{err}");
    assert!(!err.contains("unsupported in vm"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn code_for_native_builds_only_stops_lumen_run_where_it_is_used() {
    let dir = temp_dir().join(format!("lumen_low_level_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("low_level.lm");
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let run = |ending: &str| {
        let source = format!("fn cycles():\n    return asm(\"nop\", \"=r\")\n\nfn timed():\n    return cycles()\n\n{ending}");
        std::fs::write(&file, source).unwrap();
        let out = std::process::Command::new(lumen)
            .args(["run", "--vm", &file.to_string_lossy()])
            .env("LUMEN_VM_STRICT", "1")
            .env("LUMEN_RUN_NATIVE", "0")
            .output()
            .unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).replace('\r', "");
        (out.status.success(), text(&out.stdout), text(&out.stderr))
    };
    // No use of it: a file may have fast paths that only a build takes.
    assert_eq!(run("print(\"ran\")\n"), (true, "ran\n".into(), String::new()));
    // A use, direct or not, is reported before anything runs.
    for ending in [
        "print(\"ran\")\nprint(timed())\n",
        "fn main():\n    print(\"ran\")\n    let f = timed\n    print(f())\n",
    ] {
        let (ok, stdout, stderr) = run(ending);
        assert!(!ok && stdout.is_empty(), "{stdout}{stderr}");
        assert!(stderr.contains("inline assembly") && stderr.contains("`lumen build`"), "{stderr}");
        assert!(stderr.contains("low_level.lm:2:5"), "{stderr}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cffi_callback_errors_stop_at_the_callback_boundary() {
    // A raise inside a callback returns 0 to the C caller instead of
    // unwinding through C frames; the first message waits for
    // cffi.callback_error(). 300 calls also check the try stack is popped.
    let dir = temp_dir().join(format!("lumen_cb_error_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("cb_error.lm");
    std::fs::write(
        &lm,
        r#"import cffi
import mem

fn fail_callback():
    raise "expected callback failure"

fn add_one(x):
    return x + 1

fn main():
    let bad = cffi.callback(fail_callback)
    let good = cffi.callback(add_one)
    let total = 0
    for i in range(300):
        total = total + cffi.call_raw(bad, [], 0)
    print(total, cffi.callback_error(), cffi.callback_error())
    print(cffi.call_raw(good, [41], 0))
    print(cffi.callback_free(bad), cffi.callback_free(good))
"#,
    )
    .unwrap();
    let output = run_all_backends(&dir, &lm, "cb_error", true);
    assert_eq!(
        output.trim(),
        "0 expected callback failure nil\n42\ntrue true"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cffi_call_raw_rejects_float_values_before_native_entry() {
    let root = temp_dir().join(format!("lumen_call_raw_float_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let source = root.join("reject_float.lm");
    std::fs::write(
        &source,
        "import cffi\nfn main():\n    cffi.call_raw(1, [1.5], 0)\n",
    )
    .unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    for engine in ["--interp", "--vm"] {
        let output = std::process::Command::new(lumen)
            .args(["run", engine, &source.to_string_lossy()])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{engine} accepted a float argument");
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("floating-point arguments are unsupported"),
            "{engine} diagnostic: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let executable = root.join(if cfg!(windows) { "reject_float.exe" } else { "reject_float" });
    let build = std::process::Command::new(lumen)
        .args(["build", &source.to_string_lossy(), "-o", &executable.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "native build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let output = std::process::Command::new(executable).output().unwrap();
    assert!(!output.status.success(), "native runtime accepted a float argument");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("floating-point arguments are unsupported"),
        "native diagnostic: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(windows)]
#[test]
fn exported_repr_c_struct_parameters_arrive_by_value_from_c() {
    // An export that takes a repr(C) struct by value received a cbuf, but
    // the body treated it as an integer address, read address 0 and
    // crashed. Typed access now takes a cbuf's storage on every backend.
    if std::process::Command::new("gcc").arg("--version").output().is_err() {
        eprintln!("SKIP exported_repr_c_struct_parameters: gcc not found");
        return;
    }
    let lumen = env!("CARGO_BIN_EXE_lumen");
    for &backend in if cfg!(windows) { &["llvm", "asm"][..] } else { &["llvm"] } {
        let dir = temp_dir().join(format!("lumen_byval_export_{backend}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("lib.lm"), concat!(
            "repr(C) struct Rect:\n    w: f64\n    h: f64\n\n",
            "repr(C) struct Pair:\n    a: i32\n    b: i32\n\n",
            "repr(C) struct Big:\n    x: i64\n    y: i64\n    z: i64\n\n",
            "export fn rect_area(r: Rect) -> f64:\n    return r.w * r.h\n\n",
            "export fn pair_sum(p: Pair) -> i64:\n    return p.a + p.b\n\n",
            "export fn big_sum(v: Big) -> i64:\n    return v.x + v.y + v.z\n",
        )).unwrap();
        std::fs::write(dir.join("main.c"), concat!(
            "#include <stdio.h>\n#include \"bv.h\"\n",
            "int main(void) {\n",
            "    Rect r = {3.0, 4.5}; Pair p = {-5, 47}; Big b = {1, 2, 3};\n",
            "    printf(\"%g %lld %lld\\n\", rect_area(r), (long long)pair_sum(p), (long long)big_sum(b));\n",
            "    return 0;\n}\n",
        )).unwrap();
        let b = std::process::Command::new(lumen)
            .args(["build", "lib.lm", "--kind", "cdylib", "--backend", backend, "-o", "bv.dll"])
            .current_dir(&dir).output().unwrap();
        assert!(b.status.success(), "{backend} cdylib build failed: {}", String::from_utf8_lossy(&b.stderr));
        let cc = std::process::Command::new("gcc")
            .args(["main.c", "bv.dll", "-o", "main.exe"]).current_dir(&dir).output().unwrap();
        assert!(cc.status.success(), "gcc failed: {}", String::from_utf8_lossy(&cc.stderr));
        let r = std::process::Command::new(dir.join("main.exe")).current_dir(&dir).output().unwrap();
        assert!(r.status.success(), "{backend}: C consumer crashed: {:?}", r.status);
        assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), "13.5 42 6", "{backend}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(windows)]
#[test]
fn c_width_aliases_type_check_and_lay_out_on_every_engine() {
    // `c_int`, `c_long` and `size_t` are documented extern types, but the
    // type checker rejected an int argument for them and repr(C) layout did
    // not know `size_t`. Windows is LLP64, so c_long is 4 bytes here.
    let dir = temp_dir().join(format!("lumen_c_alias_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("ca.lm");
    std::fs::write(&lm, r#"repr(C) struct Hdr:
    a: c_int
    b: c_long
    n: size_t

extern "C" from "msvcrt.dll":
    fn strlen(s: str) -> size_t
    fn labs(x: c_long) -> c_long
    fn abs(x: c_int) -> c_int

fn main():
    print(strlen("hello"), labs(-7), abs(-3))
    print(sizeof(Hdr), offsetof(Hdr, n))
"#).unwrap();
    let out = run_all_backends(&dir, &lm, "ca", true);
    assert_eq!(out.trim(), "5 7 3\n16 8");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[test]
fn extern_narrow_returns_extend_from_the_declared_width() {
    // Win64 leaves the bits above a narrow C result undefined. The
    // interpreter, VM and assembly backend used all 64 bits of RAX, so an
    // `-> i32` of -7 read as 4294967289 and `-> bool` printed an integer.
    let dir = temp_dir().join(format!("lumen_narrow_ret_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("narrow.lm");
    std::fs::write(&lm, r#"extern "C" from "msvcrt.dll":
    fn atoi(s: str) -> i32
    fn atol(s: str) -> i16
    fn strtoul(s: str, endp: ptr, base: i64) -> u8
    fn strtol(s: str, endp: ptr, base: i64) -> bool

fn main():
    print(atoi("-7"), atol("40000"), strtoul("511", 0, 10))
    print(strtol("256", 0, 10), strtol("1", 0, 10))
"#).unwrap();
    let out = run_all_backends(&dir, &lm, "narrow", true);
    assert_eq!(out.trim(), "-7 -25536 255\nfalse true");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dll_export_declared_handle_returns_a_struct() {
    // `-> handle` accepts any managed value, as docs/lumen/dlls.md shows;
    // the type checker rejected a struct.
    let dir = temp_dir().join(format!("lumen_handle_ret_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("h.lm");
    std::fs::write(&lm, "struct Counter:\n    n: i64\n\nexport fn counter_new(start: i64) -> handle:\n    return Counter(start)\n\nexport fallible fn counter_get(h: handle) -> i64:\n    let c = handle_get(h)\n    return c.n\n").unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(["check", &lm.to_string_lossy()])
        .output()
        .unwrap();
    assert!(out.status.success(), "check failed: {}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cffi_peek_i16_reads_signed_raw_pointer() {
    let dir = temp_dir().join(format!("lumen_peek_i16_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("peek_i16.lm");
    std::fs::write(
        &lm,
        r#"import cffi
fn main():
    let bytes = cffi.cbuf(4)
    cffi.set_i16(bytes, 0, -12345)
    cffi.set_i16(bytes, 2, 23456)
    print(str(cffi.peek_i16(cffi.addr(bytes))) + "|" + str(cffi.peek_i16(cffi.addr(bytes) + 2)))
"#,
    )
    .unwrap();
    let output = run_all_backends(&dir, &lm, "peek_i16", false);
    assert_eq!(output.trim(), "-12345|23456");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_e_dlopen_call_raw_and_6arg_closure() {
    let dir = temp_dir().join(format!("lumen_we_ffi_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("ffi_6arg.lm");
    let (lib_name, sym_name, expected_out) = if cfg!(windows) {
        ("kernel32.dll", "GetCurrentProcessId", "31|true|true")
    } else if cfg!(target_os = "macos") {
        ("libSystem.B.dylib", "getpid", "31|true|true")
    } else {
        ("libc.so.6", "getpid", "31|true|true")
    };
    let src = format!(
        concat!(
            "import cffi\n",
            "fn make_adder(base):\n",
            "    return fn(a, b, c, d, e, f) = base + a + b + c + d + e + f\n",
            "fn main():\n",
            "    let add10 = make_adder(10)\n",
            "    let s6 = add10(1, 2, 3, 4, 5, 6)\n",
            "    let k32 = cffi.dlopen(\"{lib}\")\n",
            "    let getpid = cffi.dlsym(k32, \"{sym}\")\n",
            "    let pid = cffi.call_raw(getpid, [], 0)\n",
            "    let ok_close = cffi.dlclose(k32)\n",
            "    print(f\"{{s6}}|{{pid > 0}}|{{ok_close}}\")\n",
        ),
        lib = lib_name,
        sym = sym_name
    );
    std::fs::write(&lm, src).unwrap();
    let out = run_all_backends(&dir, &lm, "ffi_6arg", cfg!(windows));
    assert_eq!(out.trim(), expected_out);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_e_export_abi_v3_f32_bool_and_extern_lm() {
    let dir = temp_dir().join(format!("lumen_we_dll_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("vecmath.lm");
    let dll = dir.join(if cfg!(windows) {
        "vecmath.dll"
    } else if cfg!(target_os = "macos") {
        "vecmath.dylib"
    } else {
        "vecmath.so"
    });
    let src = concat!(
        "export fn mix(a: f32, flag: bool) -> f32:\n",
        "    if flag:\n",
        "        return a * 2.0\n",
        "    return a\n",
        "export fn flip(b: bool) -> bool:\n",
        "    return not b\n",
    );
    std::fs::write(&lm, src).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let status = std::process::Command::new(lumen)
        .args([
            "build",
            &lm.to_string_lossy(),
            "--backend",
            "llvm",
            "--kind",
            "cdylib",
            "-o",
            &dll.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "cdylib build failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    assert!(dll.is_file());
    let header = std::fs::read_to_string(dir.join("vecmath.h")).unwrap();
    assert!(header.contains("#define LUMEN_ABI_VERSION 3"));
    assert!(header.contains("#include <stdbool.h>"));
    assert!(header.contains("int32_t lumen_thread_attach(void);"));
    assert!(header.contains("float mix(float a, bool flag);"));
    assert!(header.contains("bool flip(bool b);"));

    let extern_lm = std::fs::read_to_string(dir.join("vecmath.extern.lm")).unwrap();
    assert!(extern_lm.contains("fn mix(a: f32, flag: bool) -> f32"));
    parse_program(&extern_lm).expect(".extern.lm must be valid Lumen syntax");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_l3_ffi_bindgen_and_cross_targets() {
    let dir = temp_dir().join(format!("lumen_wave_l3_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");

    // 1. Build a tiny native C test helper shared library for float/int callbacks and variadics.
    let c_helper = dir.join("l3helper.c");
    let helper_dll = dir.join(if cfg!(windows) {
        "l3helper.dll"
    } else if cfg!(target_os = "macos") {
        "libl3helper.dylib"
    } else {
        "libl3helper.so"
    });
    std::fs::write(
        &c_helper,
        r#"#include <stdint.h>
#include <stdio.h>
#ifdef _WIN32
#define L3_EXP __declspec(dllexport)
#else
#define L3_EXP __attribute__((visibility("default")))
#endif
typedef struct { int64_t a; int64_t b; int64_t c; } Big3;
typedef struct { int32_t x; int32_t y; } Pair8;
L3_EXP int64_t l3_call_icb(int64_t (*cb)(int64_t), int64_t x) { return cb(x); }
L3_EXP double l3_call_fcb(double (*cb)(double)) { return cb(4.0); }
L3_EXP int64_t l3_sum_pair8(Pair8 p) { return (int64_t)p.x + (int64_t)p.y; }
L3_EXP Big3 l3_make_big3(int64_t x) { Big3 r = {x, x + 1, x + 2}; return r; }
L3_EXP int64_t l3_sum_big3(Big3 b) { return b.a + b.b + b.c; }
L3_EXP int l3_fmt(char *buf, int cap, const char *fmt, int n, double v) {
    return snprintf(buf, (size_t)cap, fmt, n, v);
}
"#,
    )
    .unwrap();
    let clang_tool = lumenc::llvm::find_clang().expect("clang needed for wave L.3 test");
    let mut hcmd = std::process::Command::new(&clang_tool.program);
    hcmd.args(["-O2", "-shared"]);
    if !cfg!(windows) {
        hcmd.arg("-fPIC");
    }
    let hb = hcmd
        .args([
            "-o",
            &helper_dll.to_string_lossy(),
            &c_helper.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        hb.status.success(),
        "helper shared lib build failed: {}",
        String::from_utf8_lossy(&hb.stderr)
    );

    // 2. Keep native backend coverage for bitfields, flexible arrays, anonymous
    //    promotion, variadic printf, by-value structs, and callbacks. The shared
    //    examples/ffi fixture covers the interpreter and VM V3 contract.
    let src_path = dir.join("l3_main.lm");
    let helper_dll_esc = helper_dll.to_string_lossy().replace('\\', "\\\\");
    let libc_name = if cfg!(windows) {
        "msvcrt.dll"
    } else if cfg!(target_os = "macos") {
        "libSystem.B.dylib"
    } else {
        "libc.so.6"
    };
    let lumen_src = format!(
        r#"import mem
import cffi

repr(C) union InnerU:
    raw: u32
    bytes: [u8; 4]

repr(C) struct RegBlock:
    @bits(3) a: u32
    @bits(5) b: i32
    _anon0: InnerU
    count: u32
    items: [i32; 0]

repr(C) struct Pair8:
    x: i32
    y: i32

repr(C) struct Big3:
    a: i64
    b: i64
    c: i64

extern "C" from "{libc_name}":
    fn sprintf(buf: ptr, fmt: str, ...) -> i32

extern "C" from "{helper_dll_esc}":
    fn l3_sum_pair8(p: Pair8) -> i64
    fn l3_make_big3(x: i64) -> Big3
    fn l3_sum_big3(b: Big3) -> i64

fn add_ten(x: i64) -> i64:
    return x + 10

fn mul_half(x: f64) -> f64:
    return x * 1.5

fn fail_f64_callback(x: f64) -> f64:
    raise "expected f64 callback failure"

fn main():
    let buf = cffi.cbuf(64)
    let r = cffi.addr(buf) as *RegBlock
    r.a = 5
    r.b = -3
    r.raw = 0x12345678
    r.count = 2
    r.items[0] = 11
    r.items[1] = 29
    print(r.a, r.b, r.raw, r.items[1])

    let sbuf = cffi.cbuf(64)
    let nfmt = sprintf(cffi.addr(sbuf), "%d:%.1f", 7, 2.5)
    print(nfmt, cffi.cstr_read(cffi.addr(sbuf)))

    let pbuf = cffi.cbuf(8)
    let p = cffi.addr(pbuf) as *Pair8
    p.x = 13
    p.y = 29
    let b3 = l3_make_big3(10)
    print(l3_sum_pair8(pbuf), l3_sum_big3(b3))
    # A Lumen struct value is packed into the C layout (registers for 8
    # bytes, a copy by reference for 24).
    print(l3_sum_pair8(Pair8(-5, 47)), l3_sum_big3(Big3(1, 2, 3)))

    let lib = cffi.dlopen("{helper_dll_esc}")
    let call_i = cffi.dlsym(lib, "l3_call_icb")
    let call_f = cffi.dlsym(lib, "l3_call_fcb")
    let icb = cffi.callback(add_ten)
    let fcb = cffi.callback_f64(mul_half)
    let bad_fcb = cffi.callback_f64(fail_f64_callback)
    let iv = cffi.call_raw(call_i, [icb, 32], 0)
    let fv = cffi.call_raw(call_f, [fcb], 1)
    let bad_fv = cffi.call_raw(call_f, [bad_fcb], 1)
    let callback_err = cffi.callback_error()
    let fi = cffi.callback_free(icb)
    let ff = cffi.callback_free(fcb)
    let ff_bad = cffi.callback_free(bad_fcb)
    cffi.dlclose(lib)
    print(iv, fv, fi, ff, bad_fv, callback_err, ff_bad)
"#,
    );
    std::fs::write(&src_path, lumen_src).unwrap();

    let expected = [
        "5 -3 305419896 29",
        "5 7:2.5",
        "42 33",
        "42 6",
        "42 6.0 true true 0.0 expected f64 callback failure true",
    ]
    .join("\n");

    let interp_out = std::process::Command::new(lumen)
        .args(["run", &src_path.to_string_lossy(), "--engine", "interp"])
        .output()
        .unwrap();
    assert!(
        !interp_out.status.success(),
        "interpreter unexpectedly accepted structs by value:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&interp_out.stdout),
        String::from_utf8_lossy(&interp_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&interp_out.stderr).contains("by-value struct"),
        "interpreter rejection did not identify the struct by value:\n{}",
        String::from_utf8_lossy(&interp_out.stderr)
    );

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe = dir.join(format!("l3_main_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let b = std::process::Command::new(lumen)
            .args([
                "build",
                &src_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            b.status.success(),
            "{backend} build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&b.stdout),
            String::from_utf8_lossy(&b.stderr)
        );
        let loader_path_var = if cfg!(windows) { "PATH" } else { "LD_LIBRARY_PATH" };
        let mut loader_paths = vec![dir.clone()];
        if let Some(existing) = std::env::var_os(loader_path_var) {
            loader_paths.extend(std::env::split_paths(&existing));
        }
        let loader_path = std::env::join_paths(loader_paths).unwrap();
        let r = std::process::Command::new(&exe)
            .env(loader_path_var, loader_path)
            .output()
            .unwrap();
        assert!(
            r.status.success(),
            "{backend} run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&r.stdout),
            String::from_utf8_lossy(&r.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&r.stdout).replace("\r\n", "\n").trim(),
            expected,
            "{backend} output mismatch"
        );
    }

    // 3. cdylib exports: bitfields, flex array, by-val struct, f16, slice, callback.
    let dll_src = dir.join("l3_exports.lm");
    std::fs::write(
        &dll_src,
        r#"import mem
import math

repr(C) struct BF:
    @bits(4) lo: u32
    @bits(4) hi: u32

repr(C) struct Small2:
    x: i32
    y: i32

repr(C) struct Big3Exp:
    a: i64
    b: i64
    c: i64

export fn exp_bf() -> u32:
    return 1

export fn exp_small2(s: Small2) -> Small2:
    let p = s as *Small2
    let out = mem.alloc(8)
    let q = out as *Small2
    q.x = p.x + 1
    q.y = p.y * 2
    return out

export fn exp_big3(s: Big3Exp, delta: i64) -> Big3Exp:
    let p = s as *Big3Exp
    let out = mem.alloc(24)
    let q = out as *Big3Exp
    q.a = p.a + delta
    q.b = p.b + delta
    q.c = p.c + delta
    return out

export fn exp_half(h: f16) -> f16:
    return h * 2.0

export fn exp_slice(xs: []i32) -> i64:
    let total = 0
    for v in xs:
        total = total + v
    return total

export fn exp_cb(cb: fn(i64) -> i64, x: i64) -> i64:
    return cb(x) + 1
"#,
    )
    .unwrap();

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    let sh_ext = if cfg!(windows) { "dll" } else if cfg!(target_os = "macos") { "dylib" } else { "so" };
    for &backend in backends {
        let dll_out = dir.join(format!("l3exp_{backend}.{sh_ext}"));
        let b = std::process::Command::new(lumen)
            .args([
                "build",
                &dll_src.to_string_lossy(),
                "--kind",
                "cdylib",
                "--backend",
                backend,
                "-o",
                &dll_out.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            b.status.success(),
            "cdylib {backend} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&b.stdout),
            String::from_utf8_lossy(&b.stderr)
        );

        let hdr = dir.join(format!("l3exp_{backend}.h"));
        let host_c = dir.join(format!("host_{backend}.c"));
        let host_exe = dir.join(format!("host_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        std::fs::write(
            &host_c,
            format!(
                r#"#include <stdio.h>
#include <stdint.h>
#include "{}"
static int64_t mul3(int64_t x) {{ return x * 3; }}
int main(void) {{
    Small2 s = {{10, 7}};
    Small2 sr = exp_small2(s);
    Big3Exp b = {{1, 2, 3}};
    Big3Exp br = exp_big3(b, 10);
    int32_t arr[4] = {{1, 2, 3, 4}};
    int64_t sl = exp_slice(arr, 4);
    int64_t cb = exp_cb(mul3, 5);
    uint16_t h1 = 0x3C00; // 1.0f in IEEE 754 binary16
    uint16_t h2 = exp_half(h1);
    printf("%d %d %lld %lld %lld %lld %lld %u\n",
           sr.x, sr.y, (long long)br.a, (long long)br.b, (long long)br.c,
           (long long)sl, (long long)cb, (unsigned)h2);
    return 0;
}}
"#,
                hdr.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();
        let implib = dir.join(format!("l3exp_{backend}.dll.a"));
        let mut ccmd = std::process::Command::new(&clang_tool.program);
        ccmd.args([
            "-Wall",
            "-Wextra",
            "-I",
            &dir.to_string_lossy(),
            "-o",
            &host_exe.to_string_lossy(),
            &host_c.to_string_lossy(),
        ]);
        if cfg!(windows) {
            ccmd.arg(&implib);
        } else {
            ccmd.arg(&dll_out);
            ccmd.arg(format!("-Wl,-rpath,{}", dir.to_string_lossy()));
            ccmd.args(["-lm", "-lpthread", "-ldl"]);
        }
        let cb = ccmd.output().unwrap();
        assert!(
            cb.status.success(),
            "C host compile failed for {backend}:\n{}",
            String::from_utf8_lossy(&cb.stderr)
        );
        let hr = std::process::Command::new(&host_exe).output().unwrap();
        assert!(hr.status.success());
        assert_eq!(
            String::from_utf8_lossy(&hr.stdout).trim(),
            "11 14 11 12 13 10 16 16384",
            "C host output mismatch for {backend}"
        );
    }

    // 4. Cross-platform LLVM IR emission checks (Linux, macOS ARM64 NEON, WASM32-WASI).
    let neon_src = dir.join("neon.lm");
    std::fs::write(
        &neon_src,
        "import simd\nimport cffi\n@nogc\nfn add4(p: ptr) -> f32:\n    let a: f32x4 = simd.splat_f32x4(1.5)\n    let b: f32x4 = simd.load_f32x4(p)\n    let c: f32x4 = a + b\n    return simd.hsum_f32x4(c)\nexport fn wasm_entry(x: i64) -> i64:\n    return x + 1\nfn main():\n    let b = cffi.cbuf(16)\n    print(add4(b))\n",
    )
    .unwrap();
    for (triple, needle) in [
        ("aarch64-unknown-linux-gnu", "target triple = \"aarch64-unknown-linux-gnu\""),
        ("aarch64-apple-darwin", "target triple = \"aarch64-apple-darwin\""),
        ("x86_64-unknown-linux-gnu", "target triple = \"x86_64-unknown-linux-gnu\""),
        ("wasm32-wasi", "target triple = \"wasm32-wasi\""),
    ] {
        let em = std::process::Command::new(lumen)
            .args([
                "emit",
                &neon_src.to_string_lossy(),
                "--backend",
                "llvm",
                "--target",
                triple,
            ])
            .output()
            .unwrap();
        assert!(
            em.status.success(),
            "emit {triple} failed: {}",
            String::from_utf8_lossy(&em.stderr)
        );
        let ir = String::from_utf8_lossy(&em.stdout);
        assert!(ir.contains(needle), "missing triple {needle}:\n{ir}");
        if triple.starts_with("aarch64") {
            assert!(ir.contains("<4 x float>"), "expected NEON vector IR");
        }
        if triple == "wasm32-wasi" {
            assert!(ir.contains("p:32:32"), "expected 32-bit wasm datalayout");
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// `lumen run` on a program whose extern library exists beside it only as a
/// static archive builds it natively and links the archive (the interpreter
/// and VM can only load libraries dynamically). Skipped without gcc and ar.
#[test]
fn run_links_static_archives_natively() {
    let have = |t: &str| std::process::Command::new(t).arg("--version").output().is_ok_and(|o| o.status.success());
    if !have("gcc") || !have("ar") {
        eprintln!("skipping: gcc or ar not found");
        return;
    }
    let dir = temp_dir().join(format!("lumen_statlib_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("twice.c"), "long long tw_twice(long long n) { return 2 * n; }\n").unwrap();
    let cc = std::process::Command::new("gcc").args(["-O2", "-c", "twice.c", "-o", "twice.o"]).current_dir(&dir).status().unwrap();
    assert!(cc.success());
    let ar = std::process::Command::new("ar").args(["rcs", "libtwice.a", "twice.o"]).current_dir(&dir).status().unwrap();
    assert!(ar.success());
    std::fs::write(
        dir.join("main.lm"),
        "extern \"C\" from \"twice\":\n    fn tw_twice(n: i64) -> i64\n\nfn main():\n    print(tw_twice(21))\n",
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(["run", "main.lm"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "42", "{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An exported function keeps its C name when it reuses a builtin's name, and
/// calls to it from inside the library still reach it (LANG-40).
#[test]
fn exported_function_named_after_a_builtin_is_called_from_lumen_and_c() {
    let dir = std::env::temp_dir().join(format!("lumen_builtin_export_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("lib.lm"),
        "export fn sum(n: i64) -> i64:\n    let t = 0\n    for i in 0..n:\n        t += i\n    return t\n\
         export fn twice(n: i64) -> i64:\n    let r = sum(n)\n    return r + sum(n)\n",
    )
    .unwrap();
    let program = lumenc::compile(
        &std::fs::read_to_string(dir.join("lib.lm")).unwrap(),
        &dir,
        false,
    )
    .unwrap();
    let exports: Vec<&str> = program
        .iter()
        .filter_map(|item| match item {
            lumenc::ast::Item::Fn(f) if f.exported => Some(f.name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(exports, ["sum", "twice"]);
    std::fs::write(
        dir.join("main.lm"),
        "import lib\nprint(lib.sum(4), lib.twice(4))\n",
    )
    .unwrap();
    let out = run_all_backends(&dir, &dir.join("main.lm"), "export_sum", cfg!(windows));
    assert_eq!(out, "6 12\n");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A user function named like a builtin has an internal name. Traces, printed
/// functions and error messages, caught ones included, show the source name,
/// for the entry file and for an imported module (LANG-40).
#[test]
fn errors_name_a_function_that_reuses_a_builtin_name_as_the_source_does() {
    let dir = std::env::temp_dir().join(format!("lumen_builtin_trace_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let body = "fn sum(xs):\n    let r = 0\n    for i in 0..3:\n        r += xs[i]\n    return r\n\n\
                fn go(xs):\n    print(sum)\n    return sum(xs) + 1\n\n";
    std::fs::write(dir.join("helper.lm"), body).unwrap();
    std::fs::write(dir.join("entry.lm"), format!("{body}print(go([1]))\n")).unwrap();
    std::fs::write(dir.join("module.lm"), "import helper\nprint(helper.go([1]))\n").unwrap();
    std::fs::write(
        dir.join("arity.lm"),
        "fn sum(a, b):\n    return a\n\nlet f = sum\ntry:\n    print(f(1))\ncatch e:\n    print(e)\nprint(f(1))\n",
    )
    .unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let check = |label: &str, out: std::process::Output, wants: &[&str]| {
        let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{label}: {text}");
        assert!(!text.contains("__lm_m"), "{label}: {text}");
        for want in wants {
            assert!(text.contains(want), "{label} has no {want:?}: {text}");
        }
    };
    let programs: [(&str, &[&str]); 3] = [
        ("entry.lm", &["<fn sum>", "#0 sum", "#1 go"]),
        ("module.lm", &["<fn sum>", "#0 helper.sum", "#1 helper.go"]),
        (
            "arity.lm",
            &["\nruntime error[E0006]: sum: arity mismatch", "sum: arity mismatch: expected 2, got 1"],
        ),
    ];
    for (file, wants) in programs {
        for engine in ["--interp", "--vm"] {
            let out = std::process::Command::new(lumen)
                .args(["run", engine, file])
                .env("LUMEN_RUN_NATIVE", "0")
                .current_dir(&dir)
                .output()
                .unwrap();
            check(&format!("{engine} {file}"), out, wants);
        }
    }
    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &b in backends {
        // Native code prints every function as `<fn>`.
        for (file, wants) in [("entry.lm", ["#0 sum", "#1 go"]), ("module.lm", ["#0 helper.sum", "#1 helper.go"])] {
            let exe = dir.join(format!("{file}_{b}{}", std::env::consts::EXE_SUFFIX));
            let bld = std::process::Command::new(lumen)
                .args(["build", file, "--backend", b, "-o"])
                .arg(&exe)
                .env("LUMEN_NO_OPT", "1")
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(bld.status.success(), "{b}: {}", String::from_utf8_lossy(&bld.stderr));
            let out = std::process::Command::new(&exe).current_dir(&dir).output().unwrap();
            check(&format!("{b} {file}"), out, &wants);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// C reads a variadic argument as the kind the caller passed. A program may
/// know the kind only while it runs, and Linux keeps floats and integers in
/// separate registers. This call has too many of both, with 16 arguments in all,
/// the limit of the ASM backend.
#[test]
fn variadic_calls_pass_a_float_of_unknown_type_as_a_double() {
    let dir = temp_dir().join(format!("lumen_variadic_kinds_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let libc = if cfg!(windows) {
        "msvcrt.dll"
    } else if cfg!(target_os = "macos") {
        "libSystem.B.dylib"
    } else {
        "libc.so.6"
    };
    let source = format!(
        r#"import cffi

extern "C" from "{libc}":
    fn sprintf(out: ptr, format: str, ...) -> i32

fn same(v):
    return v

fn main():
    let out = cffi.cbuf(400)
    sprintf(out, "%.1f %lld %s %g", same(2.5), same(7), same("text"), 0.25)
    print(cffi.cstr_read(cffi.addr(out)))
    let i = [n for n in 1..6]
    let f = [n + 0.5 for n in 1..10]
    sprintf(out, "%g %g %lld %g %lld %g %lld %g %lld %g %lld %g %g %g",
        f[0], f[1], i[0], f[2], i[1], f[3], i[2], f[4], i[3], f[5], i[4], f[6], f[7], f[8])
    print(cffi.cstr_read(cffi.addr(out)))
"#
    );
    std::fs::write(dir.join("p.lm"), source).unwrap();
    let want = "2.5 7 text 0.25\n1.5 2.5 1 3.5 2 4.5 3 5.5 4 6.5 5 7.5 8.5 9.5\n";
    for engine in ["--interp", "--vm"] {
        let ran = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
            .args(["run", engine, "p.lm"])
            .env("LUMEN_RUN_NATIVE", "0")
            .current_dir(&dir)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&ran.stdout).replace('\r', "");
        assert_eq!(text, want, "{engine}: {}", String::from_utf8_lossy(&ran.stderr));
    }
    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        for optimize in [true, false] {
            let exe = dir.join(format!("{backend}_{optimize}{}", std::env::consts::EXE_SUFFIX));
            let mut build = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"));
            build.args(["build", "p.lm", "--backend", backend, "-o"]).arg(&exe).current_dir(&dir);
            if !optimize {
                build.env("LUMEN_NO_OPT", "1");
            }
            let built = build.output().unwrap();
            assert!(built.status.success(), "{backend}: {}", String::from_utf8_lossy(&built.stderr));
            let ran = std::process::Command::new(&exe).current_dir(&dir).output().unwrap();
            let text = String::from_utf8_lossy(&ran.stdout).replace('\r', "");
            assert_eq!(text, want, "{backend}, optimizer {optimize}: {}", String::from_utf8_lossy(&ran.stderr));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
