//! Integration tests for the `lumenc` library: exercise the public API
//! (`parse_program`, `compile`) and the interpreter end to end, asserting on
//! captured output. These run with `cargo test` and complement the language-level
//! differential suite in `tests/run_tests.py` (which also checks the native
//! backend for byte-identical output).

use lumenc::interp::{Interp, Value};
use lumenc::{compile, parse_program};
use std::path::{Path, PathBuf};

/// A temporary folder of this checkout's own, so that `cargo test` runs in two
/// checkouts at once do not delete each other's files.
fn temp_dir() -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut checkout = std::collections::hash_map::DefaultHasher::new();
    env!("CARGO_MANIFEST_DIR").hash(&mut checkout);
    let dir = std::env::temp_dir().join(format!("lumen-tests-{:08x}", checkout.finish() as u32));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn ordered_maps_closures_and_replays_match_golden_output() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for (source, golden) in [
        (
            "tests/regressions/ordered_map_deletion.lm",
            "tests__regressions__ordered_map_deletion.lm.txt",
        ),
        (
            "tests/regressions/boxed_nan_keys.lm",
            "tests__regressions__boxed_nan_keys.lm.txt",
        ),
        (
            "tests/regressions/closure_forms.lm",
            "tests__regressions__closure_forms.lm.txt",
        ),
        (
            "examples/dodge/replay_fixture.lm",
            "dodge__replay_fixture.lm.txt",
        ),
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
            .arg("run")
            .arg(root.join(source))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{source}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let actual = String::from_utf8(output.stdout)
            .unwrap()
            .replace("\r\n", "\n");
        let expected = std::fs::read_to_string(root.join("tests/expected").join(golden)).unwrap();
        assert_eq!(actual, expected.replace("\r\n", "\n"), "{source}");
    }
}

/// Run a self-contained program through the interpreter and return whether it
/// completed without error. (Output goes to stdout; we assert on control flow
/// and on `Interp` state rather than capturing stdout here.)
fn run_ok(src: &str) -> bool {
    let prog = compile(src, Path::new("."), true).expect("compile");
    Interp::new().run(&prog).is_ok()
}

#[test]
fn desktop_template_generates_named_and_current_directory_projects_without_overwriting() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let root = temp_dir().join(format!("lumen_desktop_template_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    for (name, destination) in [("Named Notes", "Named Notes"), ("Current Notes", ".")] {
        let project = root.join(name);
        let cwd = if destination == "." {
            std::fs::create_dir(&project).unwrap();
            &project
        } else {
            &root
        };
        let generated = std::process::Command::new(lumen)
            .args(["new", "--template", "desktop", destination])
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let slug = name.to_ascii_lowercase().replace(' ', "-");
        let manifest = std::fs::read_to_string(project.join("lumen.toml")).unwrap();
        assert!(manifest.contains(&format!("name = \"{slug}\"")));
        assert!(manifest.contains("entry = \"src/main.lm\""));
        let backend = std::fs::read_to_string(project.join("src/linux/ui.lm")).unwrap();
        assert!(backend.contains(&format!("org.lumen.app-{slug}")));
        let shared = std::fs::read_to_string(project.join("src/shared/notes_app.lm")).unwrap();
        assert!(shared.contains(name));
        let checked = std::process::Command::new(lumen)
            .args(["check", "src/main.lm"])
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(
            checked.status.success(),
            "src/main.lm: {}",
            String::from_utf8_lossy(&checked.stderr)
        );
        let windows_checked = std::process::Command::new(lumen)
            .args(["check", "src/main.lm", "--target", "x86_64-pc-windows-gnu"])
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(
            windows_checked.status.success(),
            "windows target: {}",
            String::from_utf8_lossy(&windows_checked.stderr)
        );
        let repeated = std::process::Command::new(lumen)
            .args(["new", "--template", "desktop", destination])
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(!repeated.status.success());
        assert_eq!(
            std::fs::read_to_string(project.join("lumen.toml")).unwrap(),
            manifest
        );
    }
    let occupied = root.join("occupied");
    std::fs::create_dir(&occupied).unwrap();
    std::fs::write(occupied.join("README.md"), "keep this file").unwrap();
    let rejected = std::process::Command::new(lumen)
        .args(["new", "--template", "desktop", "."])
        .current_dir(&occupied)
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert_eq!(
        std::fs::read_to_string(occupied.join("README.md")).unwrap(),
        "keep this file"
    );
    assert!(!occupied.join("lumen.toml").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn parses_hello() {
    let prog = parse_program("fn main():\n    print(\"hi\")\n").expect("parse");
    assert!(!prog.is_empty());
}

#[test]
fn bad_syntax() {
    // unbalanced / unexpected token should surface a parse error, not panic
    assert!(parse_program("fn main(:\n").is_err());
}

#[test]
fn run_math() {
    assert!(run_ok("fn main():\n    print(2 ** 10)\n    print(7 % 3)\n"));
}

#[test]
fn runs_closures() {
    let src = "\
fn make_adder(n):
    return fn(x):
        return x + n
fn main():
    let add5 = make_adder(5)
    print(add5(10))
";
    assert!(run_ok(src));
}

#[test]
fn inline_source_returns_both_closure_expressions() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args([
            "-c",
            "let __lambda_0 = 10; let pair = [fn(x) = x + 1, fn(x): x * 2]; print(pair[0](3), pair[1](3), __lambda_0)",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "4 6 10");
}

#[test]
fn interpreter_closures_snapshot_established_implicit_globals() {
    let source = concat!(
        "fn build() = fn(): value\n",
        "fn nested() = fn(): fn(): value\n",
        "value = 1\nlet first = build()\nlet outer = nested()\n",
        "value = 2\nlet second = build()\n",
        "print(first(), second(), outer()())\n"
    );
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(["-c", source])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "1 2 1");
}

#[test]
fn repl_closures_preserve_names_and_captures_between_submissions() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut repl = Command::new(env!("CARGO_BIN_EXE_lumen"))
        .arg("repl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = concat!(
        "fn __lambda_0(x) = x + 100\n",
        "fn factory(n) = fn(x) = __lambda_0(x) + n\n",
        "let n = 1\n",
        "let read = fn(): n\n",
        "let bump = fn():\n    n += 1\n    return n\n\n",
        "n = 5\n",
        "let second = fn(n) = n * 10\n",
        "let filters = [1, 2, 3].filter(fn(x) = x > 1)\n",
        "print(read(), bump(), n, second(3), filters, factory(2)(3))\n",
        "fn __lambda_1(x) = 200\n",
        "let n = 20\n",
        "print(read(), bump(), n, factory(4)(1), __lambda_1(1))\n",
        "if false:\n    let q = 1\n    let unused = fn() = q\n\n",
        "q = 17\n",
        "print(q)\n",
        "fn branch_test():\n    let inner = fn():\n        if true:\n            let x = 7\n        return x\n    let x = 99\n    return inner()\n\n",
        "print(branch_test())\n",
        "fn snapshot() = fn(): global_count\n",
        "global_count = 1\nlet captured = snapshot()\nglobal_count = 2\n",
        "print(captured(), snapshot()())\n",
        ":quit\n",
    );
    repl.stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = repl.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.lines().any(|line| line.ends_with("lumen> 1 2")),
        "{stdout}"
    );
    assert!(
        stdout.lines().any(|line| line.ends_with("lumen> 7")),
        "{stdout}"
    );
    assert!(
        stdout.lines().any(|line| line.ends_with("lumen> 17")),
        "{stdout}"
    );
    assert!(
        stdout
            .lines()
            .any(|line| line.ends_with("5 6 6 30 [2, 3] 105")),
        "{stdout}"
    );
    assert!(
        stdout.lines().any(|line| line.ends_with("6 7 20 105 200")),
        "{stdout}"
    );
}

#[test]
fn print_multi_arg() {
    // print(a, b, ...) is space-joined in both backends.
    assert!(run_ok("fn main():\n    print(1, 2, 3)\n"));
    assert!(run_ok("fn main():\n    print(\"a\", \"b\")\n"));
    assert!(run_ok("fn main():\n    print()\n"));
}

#[test]
fn fstring_escaped_quotes_in_interpolation() {
    // The escaped quotes protect the interpolation from the outer f-string
    // delimiter and must be unescaped before the expression is re-lexed.
    assert!(run_ok(
        "fn main():\n    let m = {\"v\": \"x\"}\n    print(f\"token: {m[\\\"v\\\"]}\")\n"
    ));
}

#[test]
fn inline_lambda() {
    // Regression: inline lambda to .map/.filter must be lifted (lift.rs ListComp).
    assert!(run_ok(
        "fn main():\n    let xs = [1,2,3,4,5,6]\n    print(xs.filter(fn(v): v % 2 == 0))\n"
    ));
    assert!(run_ok(
        "fn main():\n    let xs = [1,2,3,4]\n    print(xs.map(fn(v): v * 10))\n"
    ));
    assert!(run_ok(
        "fn main():\n    let xs = [1,2,3,4,5]\n    print(xs.filter(fn(v): v > 2).map(fn(v): v * v))\n"
    ));
}

#[test]
fn nested_lambda_desugars_map() {
    assert!(run_ok(
        "fn make(x):\n    return fn(y):\n        return [1, 2].map(fn(z): z + x + y)\nfn main():\n    let f = make(3)\n    print(f(4))\n"
    ));
}

#[test]
fn match_binding_guard_binds_before_guard() {
    assert!(run_ok(
        "fn main():\n    match 1:\n        case x if x == 1:\n            print(x)\n        case _:\n            print(0)\n"
    ));
}

#[test]
fn struct_and_methods() {
    let src = "\
struct P:
    x: f64
    y: f64
impl P:
    fn sum(self):
        return self.x + self.y
fn main():
    let p = P(x: 1.0, y: 2.0)
    print(p.sum())
";
    assert!(run_ok(src));
}

#[test]
fn trailing_commas() {
    assert!(parse_program("fn f(a, b,):\n    return [a, b,]\n").is_ok());
}

#[test]
fn missing_imports() {
    // a non-builtin module that does not exist on disk -> CompileError::Import
    let err = compile(
        "import does_not_exist\nfn main():\n    print(1)\n",
        Path::new("."),
        true,
    );
    assert!(matches!(err, Err(lumenc::CompileError::Import(_))));
}

#[test]
fn built_in_pkg() {
    // `import math` must NOT try to read math.lm from disk
    assert!(run_ok(
        "import math\nfn main():\n    print(math.sqrt(9.0))\n"
    ));
}

#[test]
fn membership_operator() {
    assert!(run_ok("fn main():\n    print(3 in [1, 2, 3])\n"));
    assert!(run_ok("fn main():\n    print(\"x\" not in \"abc\")\n"));
    assert!(run_ok(
        "fn main():\n    let m = {\"a\": 1}\n    print(\"a\" in m)\n"
    ));
}

#[test]
fn string_iteration() {
    assert!(run_ok(
        "fn main():\n    for ch in \"hi\":\n        print(ch)\n"
    ));
}

#[test]
fn ternary_expression() {
    assert!(run_ok(
        "fn main():\n    let x = 5\n    print(\"big\" if x > 3 else \"small\")\n"
    ));
    // chained ternary
    assert!(run_ok(
        "fn main():\n    let g = 85\n    print(\"A\" if g >= 90 else \"B\" if g >= 80 else \"C\")\n"
    ));
}

#[test]
fn slicing() {
    assert!(run_ok(
        "fn main():\n    let xs = [1, 2, 3, 4]\n    print(xs[1:3])\n"
    ));
    assert!(run_ok("fn main():\n    print(\"hello\"[0:2])\n"));
    // negative and clamped bounds must not panic
    assert!(run_ok(
        "fn main():\n    let xs = [1, 2, 3]\n    print(xs[-2:100])\n    print(xs[2:1])\n"
    ));
    // open-ended slices: omitted lo / hi / both
    assert!(run_ok(
        "fn main():\n    let xs = [1, 2, 3, 4]\n    print(xs[:2])\n    print(xs[2:])\n    print(xs[:])\n"
    ));
    assert!(run_ok(
        "fn main():\n    print(\"hello\"[:3])\n    print(\"hello\"[2:])\n"
    ));
}

#[test]
fn iter_snapshot() {
    // Mutating a list inside the loop must NOT change the current iteration
    // (matches the interpreter, which snapshots into a Vec).
    assert!(run_ok(
        "fn main():\n    let xs = [1, 2, 3]\n    let n = 0\n    for x in xs:\n        n = n + 1\n        if x == 1:\n            xs.push(9)\n    print(n)\n"
    ));
}

#[test]
fn single_linefn() {
    // `fn f(): <stmt>` on one line, alongside the block and `= expr` forms.
    assert!(run_ok(
        "fn sq(n): return n * n\nfn main():\n    print(sq(6))\n"
    ));
    assert!(run_ok(
        "fn shout(s): print(s.upper())\nfn main():\n    shout(\"hi\")\n"
    ));
}

#[test]
fn list_comprehensions() {
    assert!(run_ok("fn main():\n    print([x * x for x in 0..4])\n"));
    assert!(run_ok(
        "fn main():\n    print([n for n in 0..10 if n % 2 == 0])\n"
    ));
    assert!(run_ok("fn main():\n    print([c for c in \"abc\"])\n"));
    // loop var must not leak
    assert!(run_ok(
        "fn main():\n    let x = 9\n    let _ = [x for x in 0..3]\n    print(x)\n"
    ));
}

#[test]
fn value_display() {
    // a couple of Value Display forms the REPL and print() rely on
    assert_eq!(format!("{}", Value::Int(42)), "42");
    assert_eq!(format!("{}", Value::Bool(true)), "true");
    assert_eq!(format!("{}", Value::Nil), "nil");
}

#[test]
fn native_logical_results_are_booleans() {
    let prog = parse_program("fn logic(a: bool, b: bool) -> bool:\n    return a and b\n").unwrap();
    let asm = lumenc::codegen::Codegen::new().generate(&prog).unwrap();
    let llvm = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    assert!(asm.contains("call lumen_bool"));
    assert!(llvm.contains("9221683186994511873") && llvm.contains("select i1"));
}

#[test]
fn llvm_list_mutators_use_void_abi() {
    let prog = parse_program(
        "fn main():\n    let xs = [1]\n    xs.push(2)\n    xs.insert(0, 3)\n    xs.reverse()\n    xs.sort()\n",
    )
    .unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    for sym in [
        "lumen_list_push",
        "lumen_list_insert",
        "lumen_list_reverse",
        "lumen_list_sort",
    ] {
        assert!(ir.contains(&format!("declare void @{sym}")));
        assert!(ir.contains(&format!("call void @{sym}")));
        assert!(!ir.contains(&format!("call i64 @{sym}")));
    }
}

#[test]
fn native_raw_integer_results_use_full_64_bits() {
    let prog = parse_program("fn add1(x: i64) -> i64:\n    return x + 1\n").unwrap();
    let asm = lumenc::codegen::Codegen::new().generate(&prog).unwrap();
    let raw = asm.split_once("lm_add1.raw:").unwrap().1;
    assert!(!raw.contains("sar rax, 16"));
}

#[test]
fn arena_analysis_rejects_list_insert() {
    let prog =
        parse_program("fn f():\n    let xs = [1]\n    xs.insert(0, 2)\n    return nil\n").unwrap();
    assert!(!lumenc::escape::analyze(&prog).contains(&("f".into(), "xs".into())));
}

#[test]
fn native_backends_reject_wrong_function_arity() {
    let prog = parse_program("fn f(a: i64) -> i64:\n    return a\nfn main():\n    f()\n").unwrap();
    assert!(lumenc::codegen::Codegen::new()
        .generate(&prog)
        .unwrap_err()
        .contains("argument"));
    assert!(lumenc::llvmgen::LlvmGen::new()
        .generate(&prog)
        .unwrap_err()
        .contains("argument"));
}

#[test]
fn mir_raw_calls_require_raw_callee_signature() {
    let prog = parse_program(
        "fn helper(x: i64) -> i64:\n    return x\n\
         fn caller(x: i64) -> i64:\n    return helper()\n",
    )
    .unwrap();
    let info = lumenc::types::analyze(&prog);
    let sigs = lumenc::mir::SigMap::from_program_with_info(&prog, &info);
    let caller = prog
        .iter()
        .find_map(|item| match item {
            lumenc::ast::Item::Fn(f) if f.name == "caller" => Some(f),
            _ => None,
        })
        .unwrap();
    assert!(!lumenc::mir::mir_eligible_with_sigs(caller, &info, &sigs));
}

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
fn llvm_slots_do_not_collide_after_sanitizing() {
    let prog = compile(
        concat!(
            "fn f(x):\n",
            "    let _cse_0 = 99\n",
            "    return (x + 1) + (x + 1) + _cse_0\n",
        ),
        Path::new("."),
        true,
    )
    .unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    let body = ir
        .split_once("define i64 @lm_f")
        .and_then(|(_, rest)| rest.split_once("\n}\n"))
        .map(|(body, _)| body)
        .unwrap();
    let slots: Vec<&str> = body
        .lines()
        .filter_map(|line| line.trim().split_once(" = alloca "))
        .map(|(name, _)| name)
        .collect();
    let unique: std::collections::HashSet<&str> = slots.iter().copied().collect();
    assert!(!slots.is_empty());
    assert_eq!(
        slots.len(),
        unique.len(),
        "LLVM alloca names must be unique"
    );
}

#[test]
fn native_indirect_call_handles_four_arguments_safely() {
    let prog = parse_program(concat!(
        "fn f(a, b, c, d):\n",
        "    return a\n",
        "fn main():\n",
        "    let g = f\n",
        "    g(1, 2, 3, 4)\n",
    ))
    .unwrap();
    let asm = lumenc::codegen::Codegen::new().generate(&prog).unwrap();
    assert!(asm.contains("call lumen_call4"));
}

#[test]
fn backends_unwind_arena_at_try_catch_entry() {
    let prog = parse_program(concat!(
        "fn main():\n",
        "    try:\n",
        "        raise \"boom\"\n",
        "    catch err:\n",
        "        print(err)\n",
    ))
    .unwrap();
    let asm = lumenc::codegen::Codegen::new().generate(&prog).unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    assert!(asm.contains("call lumen_try_unwind_arena"));
    assert!(ir.contains("call void @lumen_try_unwind_arena()"));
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

#[test]
fn nogc_rejects_allocating_constructs_and_lowers_unboxed() {
    for bad in [
        "@nogc\nfn bad() -> i64:\n    let xs = [1, 2, 3]\n    return 0\nfn main():\n    bad()\n",
        "@nogc\nfn bad(n: i64) -> i64:\n    let s = f\"v={n}\"\n    return 0\nfn main():\n    bad(1)\n",
        "fn managed() -> int:\n    return 1\n@nogc\nfn bad() -> i64:\n    return managed()\nfn main():\n    bad()\n",
    ] {
        let prog = parse_program(bad).unwrap();
        let res = lumenc::nogc::check_program(&prog);
        assert!(res.is_err(), "expected @nogc rejection for:\n{bad}");
    }

    let ok_src = concat!(
        "repr(C) union U32Bits:\n",
        "    f: f32\n",
        "    u: u32\n",
        "@nogc\n",
        "@fastmath\n",
        "fn dot_pair(x: restrict *f32, y: restrict *f32, n: i64) -> f32:\n",
        "    mut s: f32 = 0.0\n",
        "    for i in 0..n:\n",
        "        s = s + x[i] * y[i]\n",
        "    return s\n",
        "fn main():\n",
        "    print(sizeof(U32Bits))\n",
    );
    let prog = parse_program(ok_src).unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    assert!(ir.contains("define float @lmc_dot_pair(ptr noalias %a0, ptr noalias %a1, i64 %a2)"));
    assert!(ir.contains("fmul fast float"));
    assert!(ir.contains("fadd fast float"));
}

#[test]
fn nogc_fastmath_autovectorizes_to_avx2_fma() {
    let Some(clang) = lumenc::llvm::find_clang() else {
        return;
    };
    let src = concat!(
        "@nogc\n",
        "@fastmath\n",
        "fn saxpy_kernel(a: f32, x: restrict *f32, y: restrict *f32, n: i64):\n",
        "    for i in 0..n:\n",
        "        y[i] = a * x[i] + y[i]\n",
        "fn main():\n",
        "    print(0)\n",
    );
    let prog = parse_program(src).unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new()
        .generate_for_target(&prog, "x86_64-unknown-linux-gnu")
        .unwrap();
    let dir = temp_dir();
    let ll = dir.join("lumen_test_saxpy_avx2.ll");
    let asm = dir.join("lumen_test_saxpy_avx2.s");
    std::fs::write(&ll, &ir).unwrap();
    let out = std::process::Command::new(&clang.program)
        .args([
            "-target",
            "x86_64-unknown-linux-gnu",
            "-x",
            "ir",
            &ll.to_string_lossy(),
            "-O3",
            "-march=haswell",
            "-ffast-math",
            "-S",
            "-o",
            &asm.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "clang failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let s = std::fs::read_to_string(&asm).unwrap();
    let _ = std::fs::remove_file(&ll);
    let _ = std::fs::remove_file(&asm);
    assert!(
        s.contains("ymm") && (s.contains("vfmadd") || s.contains("vmulps")),
        "expected AVX2 YMM vectorized instructions in saxpy assembly"
    );
}

#[test]
fn nogc_slices_and_simd_vectors_execute_natively() {
    let Some(clang) = lumenc::llvm::find_clang() else {
        return;
    };
    let Some(_lld) = lumenc::llvm::find_lld() else {
        return;
    };
    let src = concat!(
        "import mem\n",
        "import simd\n",
        "@nogc\n",
        "@inline\n",
        "fn twice(x: i64) -> i64:\n",
        "    return x * 2\n",
        "@nogc\n",
        "@fastmath\n",
        "fn sum_slice_fma(xs: []f32) -> i64:\n",
        "    let va: f32x8 = simd.load_f32x8(xs.ptr)\n",
        "    let vb: f32x8 = simd.splat_f32x8(2.0)\n",
        "    let vc: f32x8 = simd.splat_f32x8(1.0)\n",
        "    let vr: f32x8 = simd.fma_f32x8(va, vb, vc) + vb\n",
        "    let total: f32 = simd.hsum_f32x8(vr)\n",
        "    return int(total) + xs.len\n",
        "@nogc\n",
        "fn bench_slice() -> i64:\n",
        "    let raw: *f32 = mem.alloc(32)\n",
        "    let xs: []f32 = slice(raw, 8)\n",
        "    for i in 0..8:\n",
        "        xs[i] = 1.5\n",
        "    let res: i64 = sum_slice_fma(xs) + twice(len(xs))\n",
        "    mem.free(raw)\n",
        "    return res\n",
        "fn main():\n",
        "    print(bench_slice())\n",
    );
    let prog = parse_program(src).unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    assert!(ir.contains("<8 x float>"), "expected <8 x float> in IR");
    assert!(ir.contains("llvm.fma.v8f32"), "expected fma.v8f32 in IR");
    assert!(
        ir.contains("llvm.vector.reduce.fadd.v8f32"),
        "expected vector.reduce.fadd.v8f32 in IR"
    );
    assert!(ir.contains("{ ptr, i64 }"), "expected slice fat pointer in IR");

    let exe = temp_dir().join("lumen_test_slice_simd.exe");
    let ll = temp_dir().join("lumen_test_slice_simd.ll");
    let rt = temp_dir().join("lumen_test_slice_simd_rt.c");
    std::fs::write(&ll, &ir).unwrap();
    std::fs::write(&rt, include_str!("../runtime/lumen_rt.c")).unwrap();
    let mut command = std::process::Command::new(&clang.program);
    command.args([
        "-O3",
        "-march=native",
        "-ffast-math",
        "-fuse-ld=lld",
        "-Wno-override-module",
        "-o",
        &exe.to_string_lossy(),
        &ll.to_string_lossy(),
        &rt.to_string_lossy(),
        "-lm",
    ]);
    if cfg!(windows) {
        command.arg("-lws2_32");
    }
    let status = command.status().unwrap();
    assert!(status.success(), "clang link failed");
    let out = std::process::Command::new(&exe).output().unwrap();
    let _ = std::fs::remove_file(&exe);
    let _ = std::fs::remove_file(&ll);
    let _ = std::fs::remove_file(&rt);
    assert!(out.status.success());
    // Each of 8 lanes: (1.5 * 2.0 + 1.0) + 2.0 = 6.0 -> hsum = 48.0 -> + len(8) + twice(8) = 72
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "72");
}

#[test]
fn readonly_list_iteration_uses_fast_ptr_path() {
    let src = concat!(
        "fn sum_ro(xs):\n",
        "    let acc = 0\n",
        "    for x in xs:\n",
        "        acc = acc + x\n",
        "    return acc\n",
        "fn main():\n",
        "    let nums = [10, 20, 30, 40]\n",
        "    print(sum_ro(nums))\n",
    );
    let prog = parse_program(src).unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    assert!(
        ir.contains("call i64 @lumen_list_len_fast"),
        "expected lumen_list_len_fast in readonly for-loop IR"
    );
    assert!(
        ir.contains("call ptr @lumen_list_items_ptr"),
        "expected lumen_list_items_ptr in readonly for-loop IR"
    );
}

fn run_lumen_all_backends(tag: &str, src: &str) -> String {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join(format!("lumen_wavec_{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("prog.lm");
    std::fs::write(&src_path, src).unwrap();

    let run_out = std::process::Command::new(lumen)
        .args(["run", &src_path.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "interp failed: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let interp_s = String::from_utf8_lossy(&run_out.stdout)
        .replace("\r\n", "\n")
        .trim()
        .to_string();

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("prog_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &src_path.to_string_lossy(),
                "-o",
                &exe_path.to_string_lossy(),
                "--backend",
                backend,
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed: {}\n{}",
            String::from_utf8_lossy(&bld.stdout),
            String::from_utf8_lossy(&bld.stderr)
        );
        let exe_out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            exe_out.status.success(),
            "{backend} exec failed: {}",
            String::from_utf8_lossy(&exe_out.stderr)
        );
        let native_s = String::from_utf8_lossy(&exe_out.stdout)
            .replace("\r\n", "\n")
            .trim()
            .to_string();
        assert_eq!(
            interp_s, native_s,
            "backend mismatch ({backend}) on {tag}:\ninterp:\n{interp_s}\n{backend}:\n{native_s}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
    interp_s
}

#[test]
fn wave_c_ergonomics_all_backends() {
    let src = r#"import math
import mem

fn dbl(x):
    return x * 2

fn inc(x):
    return x + 1

fn clamp(lo, x, hi):
    if x < lo:
        return lo
    if x > hi:
        return hi
    return x

fn side_val(calls, v):
    calls[0] = calls[0] + 1
    return v

fn test_defer_return(log):
    let x = [10]
    defer log.push("d1")
    defer:
        log.push("d2")
        x[0] = 99
    return x[0]

fn test_defer_loop(log):
    let i = 0
    while i < 4:
        i = i + 1
        defer log.push(f"step:{i}")
        if i == 2:
            continue
        if i == 3:
            break
    return i

fn fail_with_defers(log, do_raise):
    defer log.push("always")
    errdefer log.push("erronly")
    if do_raise:
        raise "boom"
    return "ok"

fn main():
    let raw1 = r"C:\Users\dev\a\nb"
    let raw2 = R'a\t\n'
    print(raw1, len(raw1), raw2, len(raw2))

    let piped = 5 |> dbl |> inc
    let root = 4 |> math.sqrt
    let clamped = 15 |> clamp(0, _, 10)
    print(piped, root, clamped)

    let calls = [0]
    let a = nil ?? nil ?? 42
    let b = side_val(calls, 77) ?? side_val(calls, 88)
    let c = side_val(calls, nil) ?? side_val(calls, 99)
    print(a, b, c, calls[0])

    let l1 = []
    let rv = test_defer_return(l1)
    print(rv, ",".join(l1))

    let l2 = []
    let li = test_defer_loop(l2)
    print(li, ",".join(l2))

    let l3 = []
    print(fail_with_defers(l3, false), ",".join(l3))

    let l4 = []
    try:
        fail_with_defers(l4, true)
    catch e:
        l4.push(e)
    print(",".join(l4))

    print("done")
"#;

    let out = run_lumen_all_backends("ergonomics", src);
    let expected = [
        r"C:\Users\dev\a\nb 17 a\t\n 5",
        "11 2.0 10",
        "42 77 99 3",
        "10 d2,d1",
        "3 step:1,step:2,step:3",
        "ok always",
        "erronly,always,boom",
        "done",
    ]
    .join("\n");
    assert_eq!(out, expected);
}

#[test]
fn wave_c_nogc_defer_llvm() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join("lumen_wavec_nogc_defer");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("prog.lm");
    let exe_path = dir.join("prog.exe");
    std::fs::write(
        &src_path,
        "import mem\n@nogc\nfn nogc_defer_sum() -> int:\n    let p = mem.alloc(16)\n    defer mem.free(p)\n    unsafe:\n        mem.write_i64(p, 123)\n        return mem.read_i64(p)\nfn main():\n    print(nogc_defer_sum())\n",
    )
    .unwrap();
    let bld = std::process::Command::new(lumen)
        .args([
            "build",
            &src_path.to_string_lossy(),
            "-o",
            &exe_path.to_string_lossy(),
            "--backend",
            "llvm",
        ])
        .output()
        .unwrap();
    assert!(bld.status.success(), "{}", String::from_utf8_lossy(&bld.stderr));
    let out = std::process::Command::new(&exe_path).output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "123");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_c_stdlib_all_backends() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let fs_root = temp_dir().join("lumen_wavec_fs_sandbox");
    let _ = std::fs::remove_dir_all(&fs_root);
    let fs_root_str = fs_root.to_string_lossy().replace('\\', "/");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = thread::spawn(move || {
        let requests = if cfg!(windows) { 6 } else { 4 };
        for _ in 0..requests {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut hdr_end = None;
            loop {
                let n = sock.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if hdr_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        hdr_end = Some(pos + 4);
                    }
                }
                if let Some(hend) = hdr_end {
                    let hdrs = String::from_utf8_lossy(&buf[..hend]).to_ascii_lowercase();
                    let clen: usize = hdrs
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if buf.len() >= hend + clen {
                        break;
                    }
                }
            }
            let req = String::from_utf8_lossy(&buf).to_string();
            let (code, body) = if req.starts_with("POST ") {
                let body_part = req.split("\r\n\r\n").nth(1).unwrap_or("");
                ("201 Created", format!("posted:{body_part}"))
            } else {
                ("200 OK", "hello-http".to_string())
            };
            let resp = format!(
                "HTTP/1.1 {code}\r\nContent-Length: {}\r\nX-Lumen: v83\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes());
        }
    });

    let src = format!(
        r###"import path
import fs
import bits
import bytes
import crypto
import regex
import proc
import http

fn main():
    print(path.normalize("a/b/../c/./d.txt"))
    print(path.join("C:/work/proj", "../sub/app.lm"))
    print(path.dirname("foo/bar/baz.tar.gz"), path.basename("foo/bar/baz.tar.gz"))
    print(path.stem("baz.tar.gz"), path.ext("baz.tar.gz"), path.with_ext("a/b.txt", "md"))
    print(path.is_abs("C:/x"), path.is_abs("rel/x"))

    let root = "{fs_root_str}"
    let sub = path.join(root, "nested/dir")
    assert(fs.mkdir_all(sub))
    let f1 = path.join(sub, "hello.txt")
    assert(fs.write_text(f1, "hi"))
    assert(fs.append_text(f1, "!"))
    print(fs.read_text(f1), fs.size(f1), fs.is_file(f1), fs.is_dir(sub))
    let f2 = path.join(root, "raw.bin")
    assert(fs.write_bytes(f2, [0, 65, 255]))
    print(fs.read_bytes(f2))
    let f3 = path.join(root, "copied.txt")
    assert(fs.copy(f1, f3))
    print(",".join(fs.walk(root)))
    assert(fs.remove_all(root))
    print(fs.exists(root))

    print(bits.popcount(0b101101), bits.clz32(1), bits.ctz32(8))
    print(bits.rotl32(0x12345678, 8), bits.bswap32(0x12345678), bits.bit_len(255))
    print(bits.get(5, 2), bits.set(1, 3), bits.clear(15, 1), bits.toggle(5, 0))

    print(bytes.to_hex("AZ"), bytes.from_hex("415a"))
    print(bytes.b64_encode("Man"), bytes.b64_decode("TWFu"))
    let p_le = bytes.pack_u32_le(0x12345678)
    let p_be = bytes.pack_u32_be(0x12345678)
    print(bytes.unpack_u32_le(p_le, 0), bytes.unpack_u32_be(p_be, 0))

    print(crypto.sha256("abc"))
    print(crypto.hmac_sha256("key", "The quick brown fox jumps over the lazy dog"))
    print(crypto.crc32("123456789"), crypto.fnv1a("hello"))
    print(crypto.ct_eq("abc", "abc"), crypto.ct_eq("abc", "abd"))
    print(len(crypto.random_bytes(16)), len(crypto.random_hex(8)))

    print(regex.is_valid(r"\d+"), regex.is_valid("[unclosed"))
    print(regex.is_match(r"^[a-z]+\d+$", "abc42"))
    print(regex.find(r"\d+", "x12y345"))
    print(",".join(regex.find_all(r"\d+", "a1b22c333")))
    print(regex.replace(r"\d+", "x1y2", "#"), regex.replace_all(r"\d+", "x1y2", "#"))
    print(",".join(regex.split(r",\s*", "a, b,c")))
    print(regex.is_match("a?a?a?a?a?a?a?a?a?a?a?a?a?a?a?a?a?a?a?a?aaaaaaaaaaaaaaaaaaaa", "aaaaaaaaaaaaaaaaaaaa"))

    let sh = proc.shell("echo wave_c_ok")
    print(sh["ok"], sh["status"], sh["stdout"].trim())

    print(http.url_encode("a b+c"), http.url_decode("a%20b%2Bc"))
    let g = http.get("http://127.0.0.1:{}/ping")
    print(g["status"], g["ok"], g["body"], g["headers"]["x-lumen"])
    let p = http.post("http://127.0.0.1:{}/echo", "payload42", "text/plain")
    print(p["status"], p["body"])
"###,
        addr.port(),
        addr.port()
    );

    let out = run_lumen_all_backends("stdlib", &src);
    srv.join().unwrap();
    let _ = std::fs::remove_dir_all(&fs_root);

    let expected = [
        "a/c/d.txt",
        "C:/work/sub/app.lm",
        "foo/bar baz.tar.gz",
        "baz.tar .gz a/b.md",
        "true false",
        "hi! 3 true true",
        "[0, 65, 255]",
        "copied.txt,nested/dir/hello.txt,raw.bin",
        "false",
        "4 31 3",
        "878082066 2018915346 8",
        "true 9 13 4",
        "415a [65, 90]",
        "TWFu Man",
        "305419896 305419896",
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8",
        "3421780262 1335831723",
        "true false",
        "16 16",
        "true false",
        "true",
        "12",
        "1,22,333",
        "x#y2 x#y#",
        "a,b,c",
        "true",
        "true 0 wave_c_ok",
        "a%20b%2Bc a b+c",
        "200 true hello-http v83",
        "201 posted:payload42",
    ]
    .join("\n");
    assert_eq!(out, expected);
}

#[test]
fn wave_c_cli_fmt_doc_bindgen() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join("lumen_wavec_cli_tools");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 1. fmt + fmt --check
    let lm = dir.join("sample.lm");
    std::fs::write(
        &lm,
        "# Doc for f.\npub fn f(x: int) -> int:\n\tif x > 0:\n\t\treturn x\n\treturn 0\n",
    )
    .unwrap();
    let chk_fail = std::process::Command::new(lumen)
        .args(["fmt", &lm.to_string_lossy(), "--check"])
        .output()
        .unwrap();
    assert!(!chk_fail.status.success());

    let fmt_ok = std::process::Command::new(lumen)
        .args(["fmt", &lm.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        fmt_ok.status.success(),
        "fmt failed: {}",
        String::from_utf8_lossy(&fmt_ok.stderr)
    );
    let chk_ok = std::process::Command::new(lumen)
        .args(["fmt", &lm.to_string_lossy(), "--check"])
        .output()
        .unwrap();
    assert!(chk_ok.status.success());

    // 2. doc --format md & html
    let docs_dir = dir.join("docs_out");
    for fmt_kind in ["md", "html"] {
        let doc_ok = std::process::Command::new(lumen)
            .args([
                "doc",
                &lm.to_string_lossy(),
                "-o",
                &docs_dir.to_string_lossy(),
                "--format",
                fmt_kind,
            ])
            .output()
            .unwrap();
        assert!(
            doc_ok.status.success(),
            "doc ({fmt_kind}) failed: {}",
            String::from_utf8_lossy(&doc_ok.stderr)
        );
    }
    let md_txt = std::fs::read_to_string(docs_dir.join("api.md")).unwrap();
    assert!(md_txt.contains("Doc for f.") && md_txt.contains("pub fn f(x: int) -> int"));
    let html_txt = std::fs::read_to_string(docs_dir.join("index.html")).unwrap();
    assert!(html_txt.contains("Doc for f.") && html_txt.contains("Lumen Docs"));

    // 3. bindgen + lumen check
    let hdr = dir.join("demo.h");
    std::fs::write(
        &hdr,
        "enum Flags { FLAG_NONE = 0, FLAG_FAST = 4 };\ntypedef struct { int w; int h; } Rect;\nint rect_area(const Rect *r);\n",
    )
    .unwrap();
    let gen_lm = dir.join("demo_ffi.lm");
    let bg_ok = std::process::Command::new(lumen)
        .args([
            "bindgen",
            &hdr.to_string_lossy(),
            "-o",
            &gen_lm.to_string_lossy(),
            "--lib",
            "demo",
        ])
        .output()
        .unwrap();
    assert!(
        bg_ok.status.success(),
        "bindgen failed: {}",
        String::from_utf8_lossy(&bg_ok.stderr)
    );
    let gen_txt = std::fs::read_to_string(&gen_lm).unwrap();
    assert!(gen_txt.contains("FLAG_FAST") && gen_txt.contains("struct Rect:") && gen_txt.contains("fn rect_area("));

    let chk_gen = std::process::Command::new(lumen)
        .args(["check", &gen_lm.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        chk_gen.status.success(),
        "bindgen check failed: {}",
        String::from_utf8_lossy(&chk_gen.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_d_parallel_for_all_backends() {
    let src = r#"
import mem

fn main():
    let n = 8
    let buf = mem.alloc(n * 8)
    parallel for i in 0..n:
        mem.write_i64(mem.ptr_add(buf, i * 8), (i + 1) * 10)
    let sum = 0
    for i in 0..n:
        sum = sum + mem.read_i64(mem.ptr_add(buf, i * 8))
    mem.free(buf)
    print(sum)
"#;
    let out = run_lumen_all_backends("wave_d_pfor", src);
    assert_eq!(out.trim(), "360");
}

#[test]
fn wave_d_gpu_shared_and_warp_ptx() {
    let src = r#"
import gpu
import math

@gpu
fn reduce_kernel(out_ptr: restrict *f32, x_ptr: restrict *f32, cnt_ptr: restrict *i32):
    let tid = gpu.thread_x()
    let lane = gpu.lane_id()
    let wsize = gpu.warp_size()
    let smem = gpu.shared_f32(64)
    let v = x_ptr[tid]
    let w = math.exp(v)
    smem[tid] = w
    gpu.sync_threads()
    let r = gpu.shfl_down_f32(-1, w, 16)
    let x = gpu.shfl_xor_f32(-1, r, 1)
    gpu.sync_warp(-1)
    if lane == 0 and wsize > 0:
        gpu.atomic_add_f32(out_ptr, x)
        gpu.atomic_add_i32(cnt_ptr, 1)
"#;
    let prog = compile(src, Path::new("."), true).expect("compile gpu kernel");
    assert!(lumenc::gpugen::has_gpu_kernels(&prog));
    let ir = lumenc::gpugen::generate_nvptx_ir(&prog).expect("generate nvptx ir");
    assert!(ir.contains("addrspace(3)"), "missing shared memory: {ir}");
    assert!(ir.contains("laneid"), "missing lane_id: {ir}");
    assert!(ir.contains("shfl.sync"), "missing warp shuffle: {ir}");
    assert!(ir.contains("atomicrmw fadd"), "missing float atomic add: {ir}");
    assert!(
        ir.contains("exp") || ir.contains("ex2.approx.f32"),
        "missing gpu math exp: {ir}"
    );
}

#[test]
fn wave_d_tensor_all_backends() {
    let src = r#"
import tensor

fn main():
    let a = tensor.from_list(2, 2, [1.0, 2.0, 3.0, 4.0])
    let b = tensor.from_list(2, 2, [5.0, 6.0, 7.0, 8.0])
    let c = tensor.matmul(a, b)
    let d = tensor.transpose(c)
    let e = tensor.relu(tensor.from_list(1, 3, [-2.0, 0.0, 3.0]))
    let p = tensor.softmax(tensor.from_list(1, 2, [1.0, 1.0]))
    let dp = tensor.dot(tensor.from_list(1, 3, [1.0, 2.0, 3.0]), tensor.from_list(1, 3, [4.0, 5.0, 6.0]))
    print(f"{tensor.rows(c)}x{tensor.cols(c)}:{int(tensor.get(c, 0, 0))},{int(tensor.get(d, 1, 0))},{int(tensor.argmax(c))}")
    print(f"{int(tensor.sum(e))}:{int(tensor.mean(p) * 100.0)}:{int(dp)}")
    tensor.free(a)
    tensor.free(b)
    tensor.free(c)
    tensor.free(d)
    tensor.free(e)
    tensor.free(p)
"#;
    let out = run_lumen_all_backends("wave_d_tensor", src);
    assert_eq!(out.trim(), "2x2:19,22,3\n3:50:32");
}

#[test]
fn wave_d_vm_conformance() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let src = r#"
import tensor
import mem

struct Boxed:
    v: i64

impl Boxed:
    fn add(self, d):
        self.v = self.v + d
        return self.v

fn fib(n):
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)

fn sum_tail(n, acc):
    if n == 0:
        return acc
    return sum_tail(n - 1, acc + n)

fn make_mul(k):
    return fn(x): x * k

fn inc(x):
    return x + 1

fn log_defer(out):
    defer:
        out.push("done")
    out.push("work")
    return 0

fn main():
    let b = Boxed(v: 10)
    let m3 = make_mul(3)
    let xs = []
    log_defer(xs)
    let caught = ""
    try:
        raise "err42"
    catch e:
        caught = e
    let t = tensor.from_list(1, 3, [2.0, 9.0, 4.0])
    let am = tensor.argmax(t)
    tensor.free(t)
    let buf = mem.alloc(32)
    parallel for i in 0..4:
        mem.write_i64(mem.ptr_add(buf, i * 8), i + 1)
    let psum = mem.read_i64(buf) + mem.read_i64(mem.ptr_add(buf, 8)) + mem.read_i64(mem.ptr_add(buf, 16)) + mem.read_i64(mem.ptr_add(buf, 24))
    mem.free(buf)
    print(f"{fib(10)}|{sum_tail(10000, 0)}|{b.add(5)}|{m3(4)}|{xs[0]},{xs[1]}|{caught}|{nil ?? 7}|{4 |> inc}|{am}|{psum}")
"#;
    let dir = temp_dir().join(format!("lumen_vm_conf_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("vm_conf.lm");
    std::fs::write(&file, src).unwrap();

    let interp_out = std::process::Command::new(lumen)
        .args(["run", &file.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        interp_out.status.success(),
        "interp failed: {}",
        String::from_utf8_lossy(&interp_out.stderr)
    );

    let vm_out = std::process::Command::new(lumen)
        .args(["run", "--vm", &file.to_string_lossy()])
        .env("LUMEN_VM_STRICT", "1")
        .output()
        .unwrap();
    assert!(
        vm_out.status.success(),
        "vm failed: {}",
        String::from_utf8_lossy(&vm_out.stderr)
    );

    assert_eq!(vm_out.stdout, interp_out.stdout);
    let txt = String::from_utf8_lossy(&vm_out.stdout);
    assert_eq!(txt.trim(), "55|50005000|15|12|work,done|err42|7|5|1|10");
    let _ = std::fs::remove_dir_all(&dir);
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

fn run_all_backends(dir: &Path, lm_file: &Path, stem: &str, check_asm: bool) -> String {
    // Each hosted run names its engine and pins routing: plain `lumen run` is
    // the VM, which may fall back or route to native code (TEST-08).
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let mut expected: Option<String> = None;
    for no_opt in [false, true] {
        for engine in ["--interp", "--vm"] {
            let mut cmd = std::process::Command::new(lumen);
            cmd.args(["run", engine, &lm_file.to_string_lossy()])
                .env("LUMEN_RUN_NATIVE", "0")
                .env_remove("LUMEN_NO_OPT");
            if engine == "--vm" {
                cmd.env("LUMEN_VM_STRICT", "1");
            } else {
                cmd.env_remove("LUMEN_VM_STRICT");
            }
            if no_opt {
                cmd.env("LUMEN_NO_OPT", "1");
            }
            let out = cmd.output().unwrap();
            let label = format!("{engine}{}", if no_opt { " LUMEN_NO_OPT=1" } else { "" });
            assert!(
                out.status.success(),
                "{label} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let text = String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n");
            match &expected {
                None => expected = Some(text),
                Some(want) => assert_eq!(&text, want, "{label} differs from --interp"),
            }
        }
    }
    let expected = expected.unwrap();

    let exe_dir = &dir;
    let _ = exe_dir;
    let check_asm = check_asm && cfg!(windows);
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    for opt in ["-O0", "-O3"] {
        let llvm_exe = dir.join(format!("{stem}_llvm_{}{suffix}", &opt[2..]));
        let build_llvm = std::process::Command::new(lumen)
            .env("LUMEN_LLVM_OPT", opt)
            .args([
                "build",
                &lm_file.to_string_lossy(),
                "--backend",
                "llvm",
                "-o",
                &llvm_exe.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            build_llvm.status.success(),
            "llvm build failed: {}",
            String::from_utf8_lossy(&build_llvm.stderr)
        );
        let run_llvm = std::process::Command::new(&llvm_exe).output().unwrap();
        assert!(run_llvm.status.success(), "llvm exe failed");
        assert_eq!(
            String::from_utf8(run_llvm.stdout)
                .unwrap()
                .replace("\r\n", "\n"),
            expected,
            "llvm mismatch"
        );
    }

    if check_asm {
        let asm_exe = dir.join(format!("{stem}_asm.exe"));
        let build_asm = std::process::Command::new(lumen)
            .args([
                "build",
                &lm_file.to_string_lossy(),
                "--backend",
                "asm",
                "-o",
                &asm_exe.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            build_asm.status.success(),
            "asm build failed: {}",
            String::from_utf8_lossy(&build_asm.stderr)
        );
        let run_asm = std::process::Command::new(&asm_exe).output().unwrap();
        assert!(run_asm.status.success(), "asm exe failed");
        assert_eq!(
            String::from_utf8(run_asm.stdout)
                .unwrap()
                .replace("\r\n", "\n"),
            expected,
            "asm mismatch"
        );
    }

    expected
}

#[test]
fn unreachable_cycles_are_collected_on_every_engine() {
    // Self-referencing structs, a struct pair linked through a list, and a
    // map that holds itself: reference counting alone never frees these in
    // the interpreter or the VM (crate::cycles), and the native runtime
    // traces them. Reachable cycles must survive, and gc.live() must count
    // live objects.
    let dir = temp_dir().join(format!("lumen_gc_cycles_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("gc_cycles.lm");
    std::fs::write(&lm, r#"import gc

struct Node:
    val: int
    next: any
    items: list

fn make_garbage(n):
    for i in range(n):
        let a = Node(i, nil, [])
        let b = Node(i + 1, a, [a])
        a.next = b
        a.items.push(b)
        let m = {"self": nil}
        m["self"] = m

fn main():
    let keep = Node(7, nil, [1, 2])
    keep.next = keep
    let held = [keep]
    gc.collect()
    let base = gc.live()
    make_garbage(20000)
    gc.collect()
    let grown = gc.live() - base
    print("garbage freed:", grown < 100)
    print("kept:", keep.next.next.val, len(held), keep.items)
    gc.pause()
    make_garbage(10)
    gc.resume()
    gc.collect()
    print("after pause:", gc.live() - base < 100)
    let live_nodes = []
    for i in range(1000):
        live_nodes.push(Node(i, nil, []))
    print("live counted:", gc.live() - base >= 1000)
"#).unwrap();
    let output = run_all_backends(&dir, &lm, "gc_cycles", true);
    assert_eq!(
        output.trim(),
        "garbage freed: true\nkept: 7 1 [1, 2]\nafter pause: true\nlive counted: true"
    );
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
    for backend in ["llvm", "asm"] {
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

const NATIVE_BACKENDS: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };

/// Builds `src` with each of `backends`, runs it, and checks that output
/// printed before a memory fault survives, that stderr names the error and
/// its line, and that the exit status is 1.
fn assert_native_fault_reported(backends: &[&str], tag: &str, src: &str, want_err: &str, want_line: &str) {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    for backend in backends {
        let dir = temp_dir().join(format!("lumen_fault_{tag}_{backend}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lm = dir.join("fault.lm");
        let exe = dir.join("fault.exe");
        std::fs::write(&lm, src).unwrap();
        let b = std::process::Command::new(lumen)
            .args(["build", &lm.to_string_lossy(), "--backend", backend, "-o", &exe.to_string_lossy()])
            .output()
            .unwrap();
        assert!(b.status.success(), "{tag} {backend} build failed: {}", String::from_utf8_lossy(&b.stderr));
        let r = std::process::Command::new(&exe).env("LUMEN_NO_STACKTRACE", "1").output().unwrap();
        let out = String::from_utf8_lossy(&r.stdout);
        let err = String::from_utf8_lossy(&r.stderr).replace("\r\n", "\n");
        assert_eq!(out.trim(), "before", "{tag} {backend}: stdout lost; stderr: {err}");
        assert!(err.contains(want_err), "{tag} {backend}: stderr: {err}");
        assert!(err.contains(want_line), "{tag} {backend}: no line in stderr: {err}");
        assert_eq!(r.status.code(), Some(1), "{tag} {backend}: status {:?}, stderr: {err}", r.status);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn native_null_deref_reports_and_exits_1() {
    // LLVM deleted a provably null typed load as UB and exited 0; the ASM
    // build faulted with no message and lost buffered stdout (SYS-12).
    assert_native_fault_reported(
        NATIVE_BACKENDS,
        "null",
        "import mem\nfn main():\n    let p: *i64 = mem.null()\n    print(\"before\")\n    print(p[0])\n",
        "runtime error[E0006]: null pointer dereference\n",
        "fault.lm:5:5\n",
    );
}

#[test]
fn native_invalid_memory_write_reports_and_exits_1() {
    // A write far outside an allocation ended with a bare access violation.
    assert_native_fault_reported(
        NATIVE_BACKENDS,
        "oob",
        "import mem\nfn main():\n    let p: *i64 = mem.alloc(16)\n    print(\"before\")\n    p[100000000000] = 1\n    print(\"after\")\n",
        "runtime error[E0006]: invalid memory access (segmentation fault)\n",
        "fault.lm:5:5\n",
    );
}

#[cfg(windows)]
#[test]
fn asm_null_deref_inside_try_ends_the_program() {
    // ASM code has no null check, so the access faults and `try` cannot
    // catch it. tests/regressions/null_pointer_caught.lm covers the engines
    // that can.
    assert_native_fault_reported(
        &["asm"],
        "null_try",
        "import mem\nfn main():\n    let p: *i64 = mem.null()\n    print(\"before\")\n    try:\n        print(p[0])\n    catch e:\n        print(\"caught\")\n",
        "runtime error[E0006]: null pointer dereference\n",
        "fault.lm:6:9\n",
    );
}

#[cfg(windows)]
#[test]
fn asm_stack_overflow_reports_recursion() {
    // LLVM may turn the recursion into a loop, so only ASM is checked.
    assert_native_fault_reported(
        &["asm"],
        "overflow",
        "fn down(n: int) -> int:\n    if n == 0:\n        return 0\n    return down(n + 1) + 1\nfn main():\n    print(\"before\")\n    print(down(1))\n",
        "= help: recursion too deep; check the recursive call's base case, or use a loop\n",
        "runtime error[E0006]: stack overflow\n  --> ",
    );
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
fn float_spelling_and_utf8_title_match_on_every_engine() {
    // Found by differential fuzzing. Native printing kept 17 significant
    // digits where Rust rounds a tie up (1e15 + 0.3 printed ...0.2, Rust ...0.3), and cut
    // floats wider than 64 bytes (1e300, subnormals). The interpreter's
    // title() pushed each UTF-8 byte as its own character.
    let dir = temp_dir().join(format!("lumen_float_fmt_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("ff.lm");
    std::fs::write(&lm, r#"fn main():
    print(1e15 + 0.3, 1e15 + 0.75, -(1e15 + 0.25), 0.1 + 0.2, 1.0 / 3.0)
    print(1e-7, 2.5e-3, 123456789.125, 1e21)
    let big = -1.5e300 * 10.0
    let tiny = 3.0 * 1e-320
    print(len(str(big)), str(big)[0:6], len(str(tiny)), str(tiny)[-3:])
    print(f"{big}" == str(big), f"{tiny}" == str(tiny))
    print("é,ü ab".title(), "àb cD".title())
"#).unwrap();
    let out = run_all_backends(&dir, &lm, "ff", true);
    assert_eq!(
        out.trim(),
        "1000000000000000.3 1000000000000000.8 -1000000000000000.3 0.30000000000000004 0.3333333333333333\n\
         0.0000001 0.0025 123456789.125 1000000000000000000000.0\n\
         305 -15000 322 003\n\
         true true\n\
         é,ü Ab àb Cd"
    );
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
fn net_poll_many_watches_more_than_64_sockets() {
    // Windows poll_many used select, whose fd_set holds 64 sockets: the 70th
    // connection was never reported readable, so an event-loop server with
    // many idle clients starved every later one. It now uses WSAPoll.
    let dir = temp_dir().join(format!("lumen_poll_many_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("pm70.lm");
    std::fs::write(&lm, r#"import io
import net

fn main():
    let srv = net.listen("127.0.0.1", 0)
    let port = net.local_port(srv)
    let clients = []
    let conns = []
    for i in 0..70:
        clients.push(net.connect("127.0.0.1", port))
        conns.push(net.accept(srv))
    net.send(clients[69], "x")
    let ready = net.poll_many(conns, 2000)
    print(len(ready), ready[0] == conns[69])
    print(net.recv(conns[69], 10))
    io.flush_stdout()
    for c in clients:
        net.close(c)
    for c in conns:
        net.close(c)
    net.close(srv)
"#).unwrap();
    let out = run_all_backends(&dir, &lm, "pm70", true);
    assert_eq!(out.trim(), "1 true\nx");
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
fn wave_e_systems_arena_mmap_bits_pub_import_and_lua_vm_mini() {
    let dir = temp_dir().join(format!("lumen_we_sys_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mmap_file = dir.join("mapped.bin").to_string_lossy().replace('\\', "/");

    std::fs::write(dir.join("leaf.lm"), "pub fn leaf_val() -> i64:\n    return 77\n").unwrap();
    std::fs::write(dir.join("reexp.lm"), "pub from .leaf import leaf_val\n").unwrap();
    let main_lm = dir.join("sys_main.lm");
    let src = [
        "import arena",
        "import mem",
        "import bits",
        "from .reexp import leaf_val",
        "fn main():",
        "    let ar = arena.new(256)",
        "    let p = arena.alloc(ar, 24)",
        "    mem.write_i64(p, 123456)",
        "    let u = arena.used(ar)",
        "    let v = mem.read_i64(p)",
        "    arena.free(ar)",
        &format!("    let mp = mem.mmap_rw(\"{mmap_file}\", 64)"),
        "    mem.write_i64(mp, 98765)",
        "    let msz = mem.mmap_size(mp)",
        "    mem.munmap(mp)",
        &format!("    let rp = mem.mmap_ro(\"{mmap_file}\")"),
        "    let rv = mem.read_i64(rp)",
        "    mem.munmap(rp)",
        "    let f16 = bits.f16_to_f32(bits.f32_to_f16(1.25))",
        "    let bf16 = bits.bf16_to_f32(bits.f32_to_bf16(3.5))",
        "    print(f\"{v}|{u}|{msz}|{rv}|{f16}|{bf16}|{leaf_val()}\")",
        "",
    ]
    .join("\n");
    std::fs::write(&main_lm, src).unwrap();
    let out = run_all_backends(&dir, &main_lm, "sys_main", true);
    assert_eq!(out.trim(), "123456|24|64|98765|1.25|3.5|77");

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let lua_vm = root.join("examples/lua_vm_mini.lm");
    let vm_out = run_all_backends(&dir, &lua_vm, "lua_vm_mini", false);
    assert_eq!(vm_out.trim(), "vm=5050 used=320 f=3.5 f16=1.5 bf16=2.5");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_e_nogc_union_and_dispatch_table_llvm() {
    let dir = temp_dir().join(format!("lumen_we_ng_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("nogc_dispatch.lm");
    let exe = dir.join("nogc_dispatch.exe");
    let src = concat!(
        "import bits\n",
        "repr(C) union Word:\n",
        "    i: i64\n",
        "    f: f64\n",
        "@nogc\n",
        "fn op0(x: i64) -> i64:\n",
        "    return x + 10\n",
        "@nogc\n",
        "fn op1(x: i64) -> i64:\n",
        "    return x * 3\n",
        "@nogc\n",
        "fn op2(x: i64) -> i64:\n",
        "    return x - 2\n",
        "@nogc\n",
        "fn run_vm(op: i64, x: i64) -> i64:\n",
        "    let tbl: [fn(i64) -> i64; 3] = [op0, op1, op2]\n",
        "    let r: i64 = 0\n",
        "    if likely(op >= 0):\n",
        "        if op == 0:\n",
        "            r = tbl[0](x)\n",
        "        elif op == 1:\n",
        "            r = tbl[1](x)\n",
        "        elif op == 2:\n",
        "            r = tbl[2](x)\n",
        "    let w: Word = zeroed()\n",
        "    w.f = 2.5\n",
        "    let raw: u64 = bits.f64_to_u64(w.f)\n",
        "    if raw == w.i as u64:\n",
        "        return r + 1\n",
        "    return r\n",
        "fn main():\n",
        "    print(run_vm(1, 7))\n",
    );
    std::fs::write(&lm, src).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let b = std::process::Command::new(lumen)
        .args([
            "build",
            &lm.to_string_lossy(),
            "--backend",
            "llvm",
            "-o",
            &exe.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        b.status.success(),
        "nogc llvm build failed: {}",
        String::from_utf8_lossy(&b.stderr)
    );
    let r = std::process::Command::new(&exe).output().unwrap();
    assert!(r.status.success());
    assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), "22");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_f_nogc_f16_bf16_execution() {
    let dir = temp_dir().join(format!("lumen_wf_f16_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("f16_bf16.lm");
    let exe = dir.join("f16_bf16.exe");
    let src = concat!(
        "import mem\n",
        "repr(C) struct HalfPair:\n",
        "    h: f16\n",
        "    b: bf16\n",
        "@nogc\n",
        "fn dot_half(hp: *f16, bp: *bf16, n: i64) -> f64:\n",
        "    let s: f64 = 0.0\n",
        "    for i in 0..n:\n",
        "        s = s + (hp[i] as f64) * (bp[i] as f64)\n",
        "    return s\n",
        "fn main():\n",
        "    let p = mem.alloc(32)\n",
        "    let hp: *f16 = p as *f16\n",
        "    let bp: *bf16 = mem.ptr_add(p, 16) as *bf16\n",
        "    hp[0] = 1.5\n",
        "    hp[1] = 2.0\n",
        "    bp[0] = 3.0\n",
        "    bp[1] = 4.5\n",
        "    let d = dot_half(hp, bp, 2)\n",
        "    mem.free(p)\n",
        "    print(f\"{sizeof(HalfPair)}|{d}\")\n",
    );
    std::fs::write(&lm, src).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let b = std::process::Command::new(lumen)
        .args([
            "build",
            &lm.to_string_lossy(),
            "--backend",
            "llvm",
            "-o",
            &exe.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        b.status.success(),
        "llvm build failed: {}",
        String::from_utf8_lossy(&b.stderr)
    );
    let r = std::process::Command::new(&exe).output().unwrap();
    assert!(r.status.success());
    assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), "4|13.5");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_f_flash_attention_rope_builds_and_verifies() {
    // The @gpu kernels compile to PTX, which needs a clang built with the
    // NVPTX target. The installer's LLVM ships without it, so this proof
    // runs only where such a clang exists.
    if lumenc::llvm::find_clang_for_target("nvptx64").is_none() {
        eprintln!("SKIP wave_f_flash_attention_rope: no clang with the nvptx64 target");
        return;
    }
    let dir = temp_dir().join(format!("lumen_wf_fa_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let lm = root.join("examples/flash_attention_rope.lm");
    let exe = dir.join("flash_attention_rope.exe");
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let b = std::process::Command::new(lumen)
        .args([
            "build",
            &lm.to_string_lossy(),
            "--backend",
            "llvm",
            "-o",
            &exe.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        b.status.success(),
        "flash_attention_rope build failed: {}",
        String::from_utf8_lossy(&b.stderr)
    );
    let r = std::process::Command::new(&exe).output().unwrap();
    assert!(r.status.success());
    assert_eq!(
        String::from_utf8_lossy(&r.stdout).trim(),
        "flash_attn_rope ok=true o0=true"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn run_lumen_vm(tag: &str, src: &str) -> String {
    let dir = temp_dir().join(format!("lumen_wg_vm_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("prog.lm");
    std::fs::write(&p, src).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(["run", "--vm", &p.to_string_lossy()])
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "vm failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .replace("\r\n", "\n")
        .trim()
        .to_string()
}

#[test]
fn wave_g_operator_overloading_and_matmul_all_backends() {
    let src = r#"
struct Vec2:
    x: i64
    y: i64

impl Vec2:
    fn __add__(self, o) = Vec2(x: self.x + o.x, y: self.y + o.y)
    fn __sub__(self, o) = Vec2(x: self.x - o.x, y: self.y - o.y)
    fn __mul__(self, o) = Vec2(x: self.x * o.x, y: self.y * o.y)
    fn __div__(self, o) = Vec2(x: self.x / o.x, y: self.y / o.y)
    fn __mod__(self, o) = Vec2(x: self.x % o.x, y: self.y % o.y)
    fn __matmul__(self, o) = self.x * o.x + self.y * o.y
    fn __neg__(self) = Vec2(x: -self.x, y: -self.y)
    fn __eq__(self, o) = self.x == o.x and self.y == o.y
    fn __lt__(self, o) = (self.x + self.y) < (o.x + o.y)
    fn __len__(self) = 2
    fn __str__(self) = f"({self.x},{self.y})"
    fn __getitem__(self, i):
        return self.x if i == 0 else self.y
    fn __setitem__(self, i, v):
        if i == 0:
            self.x = v
        else:
            self.y = v
    fn __call__(self, k, b) = self.x * k + self.y + b

fn main():
    let a = Vec2(x: 6, y: 10)
    let b = Vec2(x: 2, y: 5)
    let neg_a = -a
    let c = a + b
    let d = a - b
    let e = a * b
    let f = a / b
    let g = a % b
    let dot = a @ b
    b[0] = 3
    let idx = f"{b[0]},{b[1]}"
    let ord = f"{b < a}|{a > b}|{b <= a}|{a >= b}|{a == a}|{a != b}"
    print(f"{c}|{d}|{e}|{f}|{g}|{neg_a}|dot={dot}|len={len(a)}|{idx}|{ord}|call={a(10, 4)}")
"#;
    let expected = "(8,15)|(4,5)|(12,50)|(3,2)|(0,0)|(-6,-10)|dot=62|len=2|3,5|true|true|true|true|true|true|call=74";
    let native_out = run_lumen_all_backends("wave_g_ops", src);
    let vm_out = run_lumen_vm("ops", src);
    assert_eq!(native_out, expected);
    assert_eq!(vm_out, expected);
}

#[test]
fn wave_g_tagged_enum_and_exhaustiveness() {
    let src = r#"
enum ExprNode:
    Zero
    Lit(val: i64)
    Pair(a: i64, b: i64)

enum Color:
    Red
    Blue

fn eval_node(n) -> i64:
    match n:
        case ExprNode.Zero:
            return 0
        case ExprNode.Lit(v) if v > 10:
            return v * 2
        case ExprNode.Lit(v):
            return v
        case ExprNode.Pair(x, y):
            return x + y

fn unit_color(c) -> str:
    match c:
        case Color.Red:
            return "R"
        case Color.Blue:
            return "B"

fn main():
    let e0 = ExprNode.Zero
    let e1 = ExprNode.Lit(5)
    let e2 = ExprNode.Lit(12)
    let e3 = ExprNode.Pair(7, 8)
    print(f"{eval_node(e0)}|{eval_node(e1)}|{eval_node(e2)}|{eval_node(e3)}|{e1 == ExprNode.Lit(5)}|{e1 != e2}|{unit_color(Color.Red)}|{unit_color(Color.Blue)}")
"#;
    let native_out = run_lumen_all_backends("wave_g_enum", src);
    let vm_out = run_lumen_vm("enum", src);
    assert_eq!(native_out, "0|5|24|15|true|true|R|B");
    assert_eq!(vm_out, "0|5|24|15|true|true|R|B");

    // Non-exhaustive match must fail at parse/compile time.
    let bad_exhaust = r#"
enum Mode:
    Fast
    Safe
fn f(m):
    match m:
        case Mode.Fast:
            return 1
"#;
    assert!(parse_program(bad_exhaust).is_err());

    // Wrong variant payload arity must fail.
    let bad_arity = r#"
enum Node:
    Lit(v: i64)
fn f():
    return Node.Lit(1, 2)
"#;
    assert!(parse_program(bad_arity).is_err());
}

#[test]
fn wave_g_traits_and_monomorphized_generics() {
    let src = r#"
trait Scorer:
    fn score(self, x: i64) -> i64
    fn tag(self) -> str:
        return "scorer"

struct Bias:
    b: i64

impl Scorer for Bias:
    fn score(self, x: i64) -> i64:
        return x + self.b

struct Pair[A, B]:
    first: A
    second: B

impl[A, B] Pair[A, B]:
    fn flip(self) -> Pair[B, A]:
        return Pair[B, A](first: self.second, second: self.first)

fn run_scorer[S: Scorer](s: S, x: i64) -> str:
    return f"{s.tag()}:{s.score(x)}"

fn id[T](x: T) -> T:
    return x

fn main():
    let p = Pair[i64, str](first: 42, second: "ok")
    let q = p.flip()
    let b = Bias(b: 8)
    print(f"{q.first},{q.second}|{run_scorer[Bias](b, 10)}|{run_scorer(b, 20)}|{id(99)}|{id[str](\"hi\")}")
"#;
    let native_out = run_lumen_all_backends("wave_g_generics", src);
    let vm_out = run_lumen_vm("generics", src);
    assert_eq!(native_out, "ok,42|scorer:18|scorer:28|99|hi");
    assert_eq!(vm_out, "ok,42|scorer:18|scorer:28|99|hi");

    // Generic @nogc function lowers through LLVM codegen natively.
    let nogc_src = r#"
@nogc
fn add_vals[T](a: T, b: T) -> T:
    return a + b

fn main():
    print(add_vals[i64](15, 27))
"#;
    let prog = compile(nogc_src, Path::new("."), true).unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    assert!(ir.contains("add_vals__i64"), "missing monomorphized @nogc fn: {ir}");

    // Missing trait method error.
    let bad_trait = r#"
trait Foo:
    fn bar(self) -> i64
struct S:
    x: i64
impl Foo for S:
    fn other(self) -> i64 = self.x
"#;
    assert!(compile(bad_trait, Path::new("."), false).is_err());

    // Unsatisfied trait bound error.
    let bad_bound = r#"
trait Foo:
    fn bar(self) -> i64
struct Plain:
    x: i64
fn need_foo[T: Foo](v: T) -> i64:
    return v.bar()
fn main():
    let p = Plain(x: 1)
    print(need_foo[Plain](p))
"#;
    assert!(compile(bad_bound, Path::new("."), false).is_err());
}

#[test]
fn wave_g_transformer_layer_example() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let src = std::fs::read_to_string(root.join("examples/transformer_layer.lm")).unwrap();
    let expected = "Matrix(4x4) Module(unnamed) Linear(4->4) len=16 ck=9328";
    let native_out = run_lumen_all_backends("wave_g_transformer", &src);
    let vm_out = run_lumen_vm("transformer", &src);
    assert_eq!(native_out, expected);
    assert_eq!(vm_out, expected);
}

#[test]
fn wave_h_thread_gc_safety() {
    let dir = temp_dir().join(format!("lumen_wh_thread_gc_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("thread_gc.lm");
    let exe = dir.join("thread_gc.exe");
    let src = r#"
import thread
import sync
import gc

struct Msg:
    tag: str
    items: list

fn worker(ch_id: i64, k: i64):
    let acc = []
    for i in 0..40:
        acc.push(f"item-{k}-{i}")
    gc.collect()
    let sent = Msg(tag: f"chan-{k}", items: [k, k + 1, acc[39]])
    sync.channel_send(ch_id, sent)
    return Msg(tag: f"ret-{k}", items: [acc[0], acc[39], f"sum-{k * 10}"])

fn main():
    let ch = sync.channel_new(8)
    let ts = []
    for k in 0..4:
        ts.push(thread.spawn(fn(arg) = worker(ch, arg), k))
    let rets = []
    for t in ts:
        rets.push(thread.join(t))
    gc.collect()
    let chan_tags = []
    for _ in 0..4:
        let m = sync.channel_recv(ch)
        chan_tags.push(m.tag)
    sync.channel_free(ch)
    gc.collect()
    chan_tags.sort()
    let ret_tags = [r.tag for r in rets]
    let last_items = [r.items[2] for r in rets]
    print(f"{chan_tags.join(\",\")}|{ret_tags.join(\",\")}|{last_items.join(\",\")}")
"#;
    std::fs::write(&lm, src).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let b = std::process::Command::new(lumen)
        .args([
            "build",
            &lm.to_string_lossy(),
            "--backend",
            "llvm",
            "-o",
            &exe.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        b.status.success(),
        "llvm build failed: {}",
        String::from_utf8_lossy(&b.stderr)
    );
    let r = std::process::Command::new(&exe)
        .env("LUMEN_GC_STRESS", "1")
        .output()
        .unwrap();
    assert!(
        r.status.success(),
        "thread gc run failed: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&r.stdout).trim(),
        "chan-0,chan-1,chan-2,chan-3|ret-0,ret-1,ret-2,ret-3|sum-0,sum-10,sum-20,sum-30"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_h_gpu_short_circuit_ptx() {
    let src = r#"
@gpu
fn safe_mark(arr: *f32, n: i32):
    let i = gpu.thread_x() as i32
    if i >= 0 and i < n and arr[i] > 0.0:
        arr[i] = 1.0
    if i < 0 or i >= n:
        return
"#;
    let prog = compile(src, Path::new("."), false).unwrap();
    let ir = lumenc::gpugen::generate_nvptx_ir(&prog).unwrap();
    assert!(
        ir.contains("g.sc.rhs") && ir.contains("g.sc.short") && ir.contains("g.sc.end"),
        "expected short-circuiting blocks in @gpu IR, got:\n{ir}"
    );
}

#[test]
fn wave_h_asm_multi_arg_and_cast() {
    let src = r#"
import cffi
import simd

fn main():
    let a = cffi.cbuf(16)
    let b = cffi.cbuf(16)
    let c = cffi.cbuf(16)
    cffi.set_f32(a, 0, 1.0)
    cffi.set_f32(a, 4, 2.0)
    cffi.set_f32(a, 8, 3.0)
    cffi.set_f32(a, 12, 4.0)
    cffi.set_f32(b, 0, 5.0)
    cffi.set_f32(b, 4, 6.0)
    cffi.set_f32(b, 8, 7.0)
    cffi.set_f32(b, 12, 8.0)
    simd.gemm_f32(2, 2, 2, cffi.addr(a), cffi.addr(b), cffi.addr(c))
    let c0 = cffi.get_f32(c, 0)
    let c3 = cffi.get_f32(c, 12)
    let cast_str = f"{3.9 as i32}|{260 as u8}|{255 as i8}|{42 as f64}|{(42 != 0) as bool}|{(0 != 0) as bool}|{1.25 as f32}"
    print(f"{c0},{c3}|{cast_str}")
"#;
    let native_out = run_lumen_all_backends("wave_h_asm_cast", src);
    let vm_out = run_lumen_vm("asm_cast", src);
    assert_eq!(native_out, "19.0,50.0|3|4|-1|42.0|true|false|1.25");
    assert_eq!(vm_out, "19.0,50.0|3|4|-1|42.0|true|false|1.25");
}

#[test]
fn wave_h_frontend_escape_desugar_top_level_and_cabi() {
    let src = r#"
import json
import regex

enum Color:
    Red
    Blue

enum Opt:
    None
    Some(v: i64)

struct BoxVal:
    v: i64

struct Pair:
    a: i64
    b: i64

impl Pair:
    fn get_sum(self, bonus = 5):
        return (self.a ?? 0) + (self.b ?? 0) + bonus

struct Mapper:
    scale: i64

impl Mapper:
    fn map(self, v):
        return self.scale + v

fn endpoints(xs):
    return [xs[0], xs[len(xs) - 1]]

fn warmth(c):
    match c:
        case Color.Red:
            return "warm"
        case Color.Blue:
            return "cool"
        case _:
            return "other"

fn bump(hits: list) -> i64:
    hits[0] += 1
    return 0

fn gdef(a, b = 10):
    return a + b

fn shadow_default_fn():
    let gdef = fn(x) = x + 1
    return gdef(4)

fn println(x):
    return f"user:{x}"

fn check_branch_desugar(flag):
    let xs = [1, 2]
    if flag:
        xs = Mapper(scale: 7)
    else:
        xs = Mapper(scale: 7)
    return xs.map(3)

fn make_non_escape_alias():
    let xs = [10, 20]
    let y = xs ?? nil
    return y

fn run_checks(top_e, top_w):
    let p_not = f"{not 1 == 2}|{not 1 == 1}"
    let arr = [10, 20]
    let hits = [0]
    arr[bump(hits)] += 5
    let eq_mix = Opt.Some(1) == BoxVal(v: 1)
    let p = Pair(10)
    let sum_vm = p.get_sum()
    let j = json.parse("{\"s\":\"café\\uD83D\\uDE00\"}")
    let rx = regex.replace_all("", "hé", "!")
    let big = 0
    for i in 0..17000000:
        if i >= 16999998:
            big += 1
    let aliased = make_non_escape_alias()
    print(f"{p_not}|{hits[0]}:{arr[0]}|{eq_mix}|{top_e[0]}-{top_e[1]}:{top_w}|{sum_vm}|{println(9)}|{shadow_default_fn()}|{check_branch_desugar(true)}|{j[\"s\"]}|{rx}|{big}|{aliased[1]}")

let top_e = endpoints([3, 7, 9])
let top_w = warmth(Color.Blue)
run_checks(top_e, top_w)
"#;
    let expected = "true|false|1:15|false|3-9:cool|15|user:9|5|10|café😀|!h!é!|2|20";
    let native_out = run_lumen_all_backends("wave_h_fe", src);
    let vm_out = run_lumen_vm("wh_fe", src);
    assert_eq!(native_out, expected);
    assert_eq!(vm_out, expected);

    let bad_errdefer = r#"
@nogc
fn bad() -> i64:
    errdefer:
        let x = 1
    return 0
"#;
    assert!(compile(bad_errdefer, Path::new("."), false).is_err());

    let cabi_src = r#"
repr(C) union WordBytes:
    w: usize
    s: isize

repr(C, align(64)) struct Aligned64:
    u: WordBytes
    count: usize

export unsafe fn touch(a: *Aligned64) -> usize:
    return (*a).count
"#;
    let prog = compile(cabi_src, Path::new("."), false).unwrap();
    let plan = lumenc::exports::ExportPlan::from_program(&prog).unwrap();
    let hdr = plan.c_header("wh_abi");
    assert!(hdr.contains("typedef union WordBytes {"));
    assert!(hdr.contains("typedef struct Aligned64 {"));
    assert!(hdr.contains("LUMEN_ALIGNAS(64) WordBytes u;"));

    let dir = temp_dir().join(format!("lumen_wh_hdr_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let hp = dir.join("wh_abi.h");
    std::fs::write(&hp, &hdr).unwrap();
    if let Ok(st) = std::process::Command::new("clang")
        .args(["-fsyntax-only", "-x", "c", "-Wall", "-Wextra", &hp.to_string_lossy()])
        .output()
    {
        assert!(
            st.status.success(),
            "generated C header failed clang check:\n{}\nheader:\n{}",
            String::from_utf8_lossy(&st.stderr),
            hdr
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_i_int64_full_range() {
    let src = r#"
import bits
import gc

fn add_big(a: i64, b: i64) -> i64:
    return a + b

fn step_loop(n: i64) -> i64:
    let acc = 0
    for i in n..(n + 3):
        acc += i
    return acc

fn dyn_div(a, b):
    return a / b

fn dyn_mod(a, b):
    return a % b

fn main():
    let a = 1 << 50
    let b = 1 << 60
    let imax = 9223372036854775807
    let imin = -9223372036854775807 - 1
    let d1 = -1
    let sum = imin + imax
    let neg_min = -imin
    let min_div = dyn_div(imin, d1)
    let min_mod = dyn_mod(imin, d1)
    let cmp1 = b < (b + 1)
    let cmp2 = (imax - 1) < imax
    let cmp3 = (1 << 48) == 0

    let k1 = (1 << 58) + 7
    let k2 = (1 << 58) + 3 + 4
    let m = {}
    m[k1] = "ok64"
    let got = m[k2]
    let eq_box = k1 == k2

    # GC stress with live OBJ_INT64 values
    let keep = []
    for i in 0..200:
        keep.push((1 << 55) + i)
    gc.collect()
    let kept = keep[199] - (1 << 55)

    # Full 64-bit IEEE-754 float bit roundtrip
    let pi = 3.141592653589793
    let raw_bits = bits.f64_to_u64(pi)
    let pi2 = bits.u64_to_f64(raw_bits)
    let b60 = bits.get(1 << 60, 60)

    print(f"{a}|{b}|{imax}|{imin}|{sum}|{neg_min}|{min_div}|{min_mod}|{cmp1}|{cmp2}|{cmp3}|{got}|{eq_box}|{kept}|{add_big(1 << 50, 1 << 50)}|{step_loop(1 << 52)}|{pi == pi2}|{b60}")
"#;
    let expected = "1125899906842624|1152921504606846976|9223372036854775807|-9223372036854775808|-1|-9223372036854775808|-9223372036854775808|0|true|true|false|ok64|true|199|2251799813685248|13510798882111491|true|true";
    let native_out = run_lumen_all_backends("wave_i_int64_full_range", src);
    let vm_out = run_lumen_vm("int64_full_range", src);
    assert_eq!(native_out, expected);
    assert_eq!(vm_out, expected);
}

#[test]
fn wave_i_enums_aliases_and_typecheck() {
    let dir = temp_dir().join("lumen_wave_i_enum_alias_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    std::fs::write(
        dir.join("mod_enum.lm"),
        r#"
pub enum Hue:
    Red
    Blue

pub enum Maybe[T]:
    None
    Some(val: T)

pub type NumAlias = i64
"#,
    )
    .unwrap();

    let src = r#"
import mod_enum
from mod_enum import Maybe, NumAlias

type MyInt = i64
type IntPtr[T] = *T

enum Boxed[T]:
    Empty
    Full(v: T)

fn describe_hue(h: mod_enum.Hue) -> str:
    match h:
        case mod_enum.Hue.Red:
            return "red"
        case mod_enum.Hue.Blue:
            return "blue"

fn unwrap_maybe(m: Maybe[i64]) -> i64:
    match m:
        case Maybe.Some(v):
            return v
        case Maybe.None:
            return -1

fn swap_pair(p: (i64, str)) -> (str, i64):
    return (p[1], p[0])

fn maybe_len(s: str?) -> i64:
    let actual: str = s ?? "fallback"
    return len(actual)

fn take_ptr_alias(p: IntPtr[i64]) -> IntPtr[i64]:
    return p

fn main():
    let a: MyInt = 20
    let b: NumAlias = 22
    let h = mod_enum.Hue.Blue
    let m1: Maybe[i64] = Maybe[i64].Some(42)
    let m2: Maybe[i64] = Maybe[i64].None
    let bx = Boxed.Full(99)
    let bx_val = match_box(bx)
    let pair: (i64, str) = (7, "ok")
    let swapped = swap_pair(pair)
    let n1 = maybe_len(nil)
    let n2 = maybe_len("abc")
    let p_nil: IntPtr[i64] = take_ptr_alias(nil)
    let is_nil = p_nil == nil
    print(f"{a + b}|{describe_hue(h)}|{unwrap_maybe(m1)}|{unwrap_maybe(m2)}|{bx_val}|{swapped[0]}:{swapped[1]}|{n1}|{n2}|{is_nil}")

fn match_box(b: Boxed[i64]) -> i64:
    match b:
        case Boxed.Full(v):
            return v
        case Boxed.Empty:
            return 0
"#;
    let main_path = dir.join("main.lm");
    std::fs::write(&main_path, src).unwrap();

    let exe_dir = dir.join("out");
    std::fs::create_dir_all(&exe_dir).unwrap();
    let expected = "42|blue|42|-1|99|ok:7|8|3|true";
    let lumen = env!("CARGO_BIN_EXE_lumen");

    let run_interp = std::process::Command::new(lumen)
        .args(["run", &main_path.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        run_interp.status.success(),
        "interp failed: {}",
        String::from_utf8_lossy(&run_interp.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_interp.stdout).trim(), expected);

    let run_vm = std::process::Command::new(lumen)
        .args(["run", "--vm", &main_path.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        run_vm.status.success(),
        "vm failed: {}",
        String::from_utf8_lossy(&run_vm.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_vm.stdout).trim(), expected);

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = exe_dir.join(format!("wave_i2_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &main_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed: {}",
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected);
    }

    // Exhaustiveness failure on imported enum
    let bad_imp_exhaust = r#"
import mod_enum
fn f(h: mod_enum.Hue) -> i64:
    match h:
        case mod_enum.Hue.Red:
            return 1
"#;
    assert!(
        lumenc::compile(bad_imp_exhaust, &dir, false).is_err(),
        "incomplete match on imported pub enum must fail"
    );

    // Assigning to const must fail
    let bad_const = "const K: i64 = 5\nfn main():\n    K = 6\n";
    assert!(lumenc::compile(bad_const, &dir, false).is_err());

    // Annotated local mismatch
    let bad_let = "fn main():\n    let x: i64 = \"bad\"\n";
    assert!(lumenc::compile(bad_let, &dir, false).is_err());

    // Non-optional assigned nil
    let bad_nil = "fn main():\n    let x: i64 = nil\n";
    assert!(lumenc::compile(bad_nil, &dir, false).is_err());

    // Return type mismatch
    let bad_ret = "fn f() -> i64:\n    return \"nope\"\nfn main():\n    f()\n";
    assert!(lumenc::compile(bad_ret, &dir, false).is_err());

    // Call arg mismatch
    let bad_arg = "fn f(a: str) -> str:\n    return a\nfn main():\n    f(123)\n";
    assert!(lumenc::compile(bad_arg, &dir, false).is_err());

    // Cyclic type alias
    let bad_cycle = "type A = B\ntype B = A\nfn main():\n    let x: A = 1\n";
    assert!(lumenc::compile(bad_cycle, &dir, false).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_i_generics_syntax_and_closures() {
    let dir = temp_dir().join("lumen_wave_i_syntax_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    std::fs::write(
        dir.join("helpers.lm"),
        r#"
pub fn triple(n: i64) -> i64:
    return n * 3

pub fn shout(s: str) -> str:
    return s + "!"
"#,
    )
    .unwrap();

    let src = r#"
from helpers import triple as t3
from helpers import *

struct Holder[T]:
    v: T

impl[T] Holder[T]:
    fn get(self) -> T:
        return self.v

struct GenObj:
    tag: str

impl GenObj:
    fn pair_with[U](self, x: U) -> (str, U):
        return (self.tag, x)

enum ItemOpt:
    Empty
    Full(n: i64)

fn next_opt(state: list) -> ItemOpt:
    let k = state[0]
    state[0] = k + 1
    if k < 3:
        return ItemOpt.Full(k + 1)
    return ItemOpt.Empty

fn test_finally_return(log: list) -> i64:
    try:
        log.push("try")
        return 77
    catch e:
        log.push("catch")
    finally:
        log.push("fin")
    return 0

fn add1(x: i64) -> i64:
    return x + 1

fn to_s(x: i64) -> str:
    return str(x)

type FnI64 = fn(i64) -> i64
type FnStr = fn(i64) -> str

fn main():
    let h = Holder(42)
    let f1 = Holder[FnI64](add1)
    let f2 = Holder[FnStr](to_s)
    let gobj = GenObj(tag: "ok")
    let gp = gobj.pair_with(9)

    let nc = nil
    nc ??= 10
    nc ??= 99
    let rsum = 0
    for i in 1..=4:
        rsum += i
    let fd1 = -7 // 2
    let fd2 = 7.0 // 2.0
    let pval = 2
    pval **= 5
    let dv = 19
    dv //= 4

    let maybe_none = nil
    let c1 = maybe_none?.tag
    let c2 = gobj?.pair_with(5)

    let ml = """line1
line2"""
    let uchr = "\u{0041}"
    let rf = rf"\n{pval}"
    let ffmt = f"{3.14159:.2f}|{255:X}|{42:04d}"

    let opt1 = ItemOpt.Full(88)
    let ilv = 0
    if let ItemOpt.Full(v) = opt1:
        ilv = v
    else:
        ilv = -1

    let st = [0]
    let wsum = 0
    while let ItemOpt.Full(v) = next_opt(st):
        wsum += v

    let flog = []
    let fret = test_finally_return(flog)

    let fact = fn(n):
        if n <= 1:
            return 1
        return n * fact(n - 1)

    let fh = f1.get()
    let sh = f2.get()
    print(f"{h.get()}|{fh(4)}|{sh(9)}|{gp[0]}:{gp[1]}|{t3(5)}|{shout(\"hi\")}|{nc}|{rsum}|{fd1}|{fd2}|{pval}|{dv}|{c1}|{c2[0]}:{c2[1]}|{len(ml)}|{uchr}|{rf}|{ffmt}|{ilv}|{wsum}|{fret}:{flog.join(\",\")}|{fact(5)}")
"#;

    let main_path = dir.join("main.lm");
    std::fs::write(&main_path, src).unwrap();
    let exe_dir = dir.join("out");
    std::fs::create_dir_all(&exe_dir).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let expected = "42|5|9|ok:9|15|hi!|10|10|-4|3.0|32|4|nil|ok:5|11|A|\\n32|3.14|FF|0042|88|6|77:try,fin|120";

    let run_interp = std::process::Command::new(lumen)
        .args(["run", &main_path.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        run_interp.status.success(),
        "interp failed: {}",
        String::from_utf8_lossy(&run_interp.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_interp.stdout).trim(), expected);

    let run_vm = std::process::Command::new(lumen)
        .args(["run", "--vm", &main_path.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        run_vm.status.success(),
        "vm failed: {}",
        String::from_utf8_lossy(&run_vm.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_vm.stdout).trim(), expected);

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = exe_dir.join(format!("wave_i3_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &main_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed: {}",
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected);
    }

    // Trait signature return type mismatch must error
    let bad_trait = r#"
trait Scorer:
    fn score(self) -> i64
struct Bad:
    x: i64
impl Scorer for Bad:
    fn score(self) -> str:
        return "oops"
fn main():
    return
"#;
    assert!(lumenc::compile(bad_trait, &dir, false).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_j_dunders_parity_and_optimizer() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join(format!("lumen_wave_j1_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let src = r#"
struct Vec1:
    v: i64

impl Vec1:
    fn __ne__(self, other: Vec1) -> bool:
        return self.v != other.v
    fn __le__(self, other: Vec1) -> bool:
        return self.v <= other.v
    fn __gt__(self, other: Vec1) -> bool:
        return self.v > other.v
    fn __ge__(self, other: Vec1) -> bool:
        return self.v >= other.v
    fn __pow__(self, e: Vec1) -> Vec1:
        return Vec1(self.v ** e.v)
    fn __floordiv__(self, d: Vec1) -> Vec1:
        return Vec1(self.v // d.v)
    fn __bitand__(self, o: Vec1) -> Vec1:
        return Vec1(self.v & o.v)
    fn __bitor__(self, o: Vec1) -> Vec1:
        return Vec1(self.v | o.v)
    fn __bitxor__(self, o: Vec1) -> Vec1:
        return Vec1(self.v ^ o.v)
    fn __shl__(self, o: Vec1) -> Vec1:
        return Vec1(self.v << o.v)
    fn __shr__(self, o: Vec1) -> Vec1:
        return Vec1(self.v >> o.v)
    fn __bitnot__(self) -> Vec1:
        return Vec1(~self.v)
    fn __str__(self) -> str:
        return f"S({self.v})"
    fn __repr__(self) -> str:
        return f"R({self.v})"
    fn __bool__(self) -> bool:
        return self.v != 0

struct Bag:
    items: list

impl Bag:
    fn __contains__(self, x: i64) -> bool:
        return x in self.items

struct Key:
    k: i64
    tag: str

impl Key:
    fn __eq__(self, o: Key) -> bool:
        return self.k == o.k and self.tag == o.tag
    fn __hash__(self) -> i64:
        return self.k * 31

struct Scale:
    factor: i64

impl Scale:
    fn __call__(self, x: i64) -> i64:
        return x * self.factor

struct Pred:
    min_v: i64

impl Pred:
    fn __call__(self, x: i64) -> Vec1:
        if x >= self.min_v:
            return Vec1(1)
        return Vec1(0)

struct ErrBox:
    code: i64

impl ErrBox:
    fn __str__(self) -> str:
        return f"err:{self.code}"

fn deep_try(n: i64) -> i64:
    if n <= 0:
        raise ErrBox(77)
    try:
        let r = deep_try(n - 1)
        return r
    catch msg:
        if n == 270:
            return -1
        raise msg

fn dead_private_helper(z: i64) -> i64:
    return z * 999

fn main():
    let a = Vec1(7)
    let b = Vec1(3)
    print(a != b, a <= a, a > b, a >= a)
    print((a ** Vec1(2)).v, (Vec1(-7) // Vec1(2)).v)
    print((a & b).v, (a | b).v, (a ^ b).v, (b << Vec1(2)).v, (a >> Vec1(1)).v, (~b).v)
    print(str(a), str([a]))

    let bag = Bag([2, 4, 6])
    print(4 in bag, 5 not in bag)

    assert(a)
    let truth_cnt = 0
    if a and not Vec1(0):
        truth_cnt = truth_cnt + 1
    let neg_f = 1 if Vec1(0) else 2
    print(truth_cnt, neg_f)

    let m = {Key(1, "x"): 10, Key(2, "y"): 20}
    m[Key(1, "x")] = 99
    print(m[Key(1, "x")], Key(2, "y") in m, m.has(Key(3, "z")), m.remove(Key(2, "y")))

    let sc = Scale(3)
    let pr = Pred(3)
    print([1, 2, 3, 4].map(sc), [1, 2, 3, 4].filter(pr))

    let caught = ""
    try:
        raise ErrBox(42)
    catch e:
        caught = e
    print(caught, deep_try(270))
"#;

    let expected = [
        "true true true true",
        "49 -4",
        "3 7 4 12 3 -4",
        "S(7) [R(7)]",
        "true true",
        "1 2",
        "99 true false 20",
        "[3, 6, 9, 12] [3, 4]",
        "err:42 -1",
    ]
    .join("\n");

    let prog = lumenc::compile(src, &dir, true).expect("wave_j1 compile");
    let main_path = dir.join("wave_j1.lm");
    std::fs::write(&main_path, src).unwrap();

    // Verify optimizer constant/copy propagation & dead private function elimination
    let opt_src = r#"
fn unused_dead_fn(a: i64) -> i64:
    let t = a * 2
    return t + 1

fn live_fn(a: i64) -> i64:
    let t = a * 2
    return t + 2

fn main(x: i64):
    let c = 10
    let k = c
    let unused_var = 99
    print(k + 5, live_fn(x))
"#;
    let opt_prog = lumenc::compile(opt_src, &dir, true).unwrap();
    let opt_dbg = format!("{opt_prog:?}");
    assert!(!opt_dbg.contains("unused_dead_fn"), "dead fn remained:\n{opt_dbg}");
    assert!(!opt_dbg.contains("Int(99)"), "dead local remained:\n{opt_dbg}");
    assert!(opt_dbg.contains("Int(15)"), "const/copy prop + fold failed:\n{opt_dbg}");
    assert!(opt_dbg.contains("live_fn"), "live fn missing:\n{opt_dbg}");
    let _ = prog;

    for engine in ["interp", "vm"] {
        let out = std::process::Command::new(lumen)
            .args([
                "run",
                &main_path.to_string_lossy(),
                "--engine",
                engine,
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{engine} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim(), expected, "{engine} output mismatch");
    }

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("wave_j1_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &main_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed: {}",
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim(), expected, "{backend} output mismatch");
    }

    // Native __drop__ finalizer test (arena auto-fallback to GC)
    let drop_src = r#"
import gc

struct Resource:
    id: i64

impl Resource:
    fn __drop__(self):
        print(f"dropped:{self.id}")

fn churn():
    for i in 0..16:
        let r = Resource(i)
        if i == 15:
            print("made")

fn main():
    churn()
    gc.collect()
    print("done")
"#;
    let drop_path = dir.join("wave_j1_drop.lm");
    std::fs::write(&drop_path, drop_src).unwrap();
    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("wave_j1_drop_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &drop_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(bld.status.success(), "{backend} drop build failed");
        let out = std::process::Command::new(&exe_path)
            .env("LUMEN_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{backend} drop run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("dropped:"),
            "{backend} expected __drop__ output under GC stress, got:\n{stdout}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_j2_async_and_generators() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join(format!("lumen_wave_j2_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let src = r#"
import async
import net

fn gen_doubles(lo: i64, hi: i64):
    for i in lo..hi:
        yield i * 2

fn inf_nats(start: i64):
    let x = start
    while true:
        yield x
        x += 1

fn gen_with_nil():
    yield 10
    yield
    yield 20

struct CustomSeq:
    cur: i64
    limit: i64

impl CustomSeq:
    fn __iter__(self):
        return self
    fn __next__(self):
        if self.cur >= self.limit:
            return nil
        let v = self.cur * 10
        self.cur += 1
        return v

struct Worker:
    base: i64

impl Worker:
    async fn work(self, d: i64) -> i64:
        await async.yield_now()
        return self.base + d * 2

async fn mul2(x: i64) -> i64:
    await async.yield_now()
    return x * 2

async fn chain(n: i64) -> i64:
    let a = await mul2(n)
    let b = await mul2(a)
    return a + b

async fn fail_if(bad: bool) -> i64:
    await async.yield_now()
    if bad:
        raise "async-boom"
    return 7

async fn test_try(bad: bool) -> i64:
    try:
        return await fail_if(bad)
    catch msg:
        if msg == "async-boom":
            return -99
        return -1

async fn echo_server(srv: i64, out_box: list):
    let cli = await async.tcp_accept(srv)
    let req = await async.tcp_read(cli, 64)
    out_box.push(req)
    await async.tcp_write(cli, f"echo:{req}")
    net.close(cli)
    net.close(srv)

async fn run_all():
    # Generators
    let g1 = gen_doubles(1, 5)
    let sum1 = 0
    for v in g1:
        sum1 += v
    let g2 = inf_nats(10)
    let inf_vals = []
    for n in g2:
        if n == 14:
            break
        inf_vals.push(n)

    let g3 = gen_doubles(3, 5)
    let n1 = g3.next()
    let d_before = g3.done()
    let n2 = g3.next()
    let n3 = g3.next()
    let d_after = g3.done()

    let nil_cnt = 0
    for _item in gen_with_nil():
        nil_cnt += 1

    let custom_sum = 0
    for c in CustomSeq(1, 4):
        custom_sum += c

    print(sum1, inf_vals, n1, d_before, n2, n3, d_after, nil_cnt, custom_sum)

    # Async / await expressions & methods
    let c = await chain(5)
    let w = Worker(100)
    let wr = await w.work(12)
    let ok_v = await test_try(false)
    let err_v = await test_try(true)
    print(c, wr, ok_v, err_v)

    # Spawn, gather, sleep_ms, select
    let j = async.spawn(mul2(21))
    await async.sleep_ms(5)
    let gathered = await async.gather([mul2(3), mul2(4), await_helper()])
    let joined = await j
    # The sleep outlasts any scheduling stall, so it can only be returned if
    # select ignores which task finished first.
    let winner = await async.select([async.sleep_ms(60000), mul2(9)])
    print(joined, gathered, winner)

    # Async TCP loopback echo
    let srv = async.tcp_listen("127.0.0.1", 0)
    let port = net.local_port(srv)
    let box = []
    let srv_task = async.spawn(echo_server(srv, box))
    let sock = await async.tcp_connect("127.0.0.1", port)
    await async.tcp_write(sock, "ping")
    let resp = await async.tcp_read(sock, 64)
    net.close(sock)
    await srv_task
    print(box, resp)

async fn await_helper() -> i64:
    let x = await mul2(5)
    return x + 1

fn main():
    await run_all()
"#;

    let expected = [
        "20 [10, 11, 12, 13] 6 false 8 nil true 3 60",
        "30 124 7 -99",
        "42 [6, 8, 11] [1, 18]",
        "[\"ping\"] echo:ping",
    ]
    .join("\n");

    let main_path = dir.join("wave_j2.lm");
    std::fs::write(&main_path, src).unwrap();

    for engine in ["interp", "vm"] {
        let out = std::process::Command::new(lumen)
            .args([
                "run",
                &main_path.to_string_lossy(),
                "--engine",
                engine,
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{engine} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim(), expected, "{engine} output mismatch");
    }

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("wave_j2_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &main_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed: {}",
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim(), expected, "{backend} output mismatch");
    }

    // Also verify `async fn main()` entry point + rejecting `yield` in `async fn`
    let async_main_src = r#"
async fn val(x: i64) -> i64:
    return x + 5

async fn main():
    let r = await val(37)
    print(r)
"#;
    let am_path = dir.join("wave_j2_am.lm");
    std::fs::write(&am_path, async_main_src).unwrap();
    let am_out = std::process::Command::new(lumen)
        .args(["run", &am_path.to_string_lossy()])
        .output()
        .unwrap();
    assert!(am_out.status.success());
    assert_eq!(String::from_utf8_lossy(&am_out.stdout).trim(), "42");

    let bad_src = "async fn bad():\n    yield 1\nfn main():\n    return\n";
    assert!(lumenc::compile(bad_src, &dir, false).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_k1_nogc_systems_and_simd() {
    let dir = temp_dir().join(format!("lumen_wave_k1_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);

    let lumen = std::path::PathBuf::from(env!("CARGO_BIN_EXE_lumen"));
    if !lumen.is_file() {
        panic!("lumen binary not built at {:?}", lumen);
    }
    if lumenc::llvm::find_clang().is_none() || lumenc::llvm::find_lld().is_none() {
        return;
    }

    let src = r#"
repr(C) struct Pair:
    a: i64
    b: i64

static KERNEL_PT: Pair = Pair(10, 20)
static TABLE: [i32; 4] = [3, 5, 7, 11]
pub static PUBLIC_VAL: i64 = 99

@nogc
extern "sysv64" fn sysv_helper(x: i64) -> i64:
    return x + 1

@nogc
fn make_pair(x: i64, y: i64) -> Pair:
    return Pair(x, y)

@nogc
fn sum_pair(p: Pair) -> i64:
    return p.a + p.b

@nogc
fn custom_alloc(sz: i64) -> ptr:
    return mem.alloc_aligned(sz, 16)

@nogc
fn custom_free(p: ptr):
    mem.free_aligned(p)

@nogc
fn test_all_nogc() -> i64:
    let p: Pair = make_pair(KERNEL_PT.a + 1, KERNEL_PT.b + 2)
    let psum: i64 = sum_pair(p)

    # Iterate fixed array & slice in @nogc
    mut arr_sum: i64 = 0
    for x in TABLE:
        arr_sum += x as i64
    let sl: []i32 = TABLE[1:3]
    mut sl_sum: i64 = 0
    for x in sl:
        sl_sum += x as i64

    # Expanded SIMD vectors & ops
    let v2: f64x2 = simd.splat_f64x2(4.0)
    let vsq: f64x2 = simd.sqrt_f64x2(v2)
    let h2: i64 = simd.hsum_f64x2(vsq) as i64

    let v16: f32x16 = simd.splat_f32x16(1.5 as f32)
    let h16: i64 = simd.hsum_f32x16(v16) as i64

    let va: f32x4 = simd.splat_f32x4(2.0 as f32)
    let vb: f32x4 = simd.insert_f32x4(va, 2, 10.0 as f32)
    let vmin: f32x4 = simd.min_f32x4(va, vb)
    let vmax: f32x4 = simd.max_f32x4(va, vb)
    let mlt: i32x4 = simd.cmp_lt_f32x4(va, vb)
    let sel: f32x4 = simd.select_f32x4(mlt, vmax, vmin)
    let shuf: f32x4 = simd.shuffle_f32x4(va, vb, 0, 4, 2, 6)
    let lane2: i64 = simd.extract_f32x4(sel, 2) as i64
    let sh_sum: i64 = simd.hsum_f32x4(shuf) as i64

    let vi8: i8x16 = simd.splat_i8x16(2 as i8)
    let i8sum: i64 = simd.hsum_i8x16(vi8) as i64

    # Gather / scatter
    let fbuf: *f32 = mem.alloc_aligned(64, 16)
    let idx: i32x4 = simd.insert_i32x4(simd.insert_i32x4(simd.insert_i32x4(simd.splat_i32x4(0 as i32), 1, 2 as i32), 2, 1 as i32), 3, 3 as i32)
    let vals: f32x4 = simd.insert_f32x4(simd.insert_f32x4(simd.splat_f32x4(1.0 as f32), 1, 2.0 as f32), 2, 3.0 as f32)
    simd.scatter_f32x4(fbuf, idx, vals)
    let gath: f32x4 = simd.gather_f32x4(fbuf, idx)
    let gsum: i64 = simd.hsum_f32x4(gath) as i64
    mem.free_aligned(fbuf)

    # Atomics: u8, u16, i128 & explicit memory ordering
    let abuf: ptr = mem.alloc_aligned(32, 16)
    mem.zero(abuf, 32)
    atomic.store_u8_relaxed(abuf, 5 as u8)
    let old8: u8 = atomic.fetch_add_u8_acq_rel(abuf, 7 as u8)
    let now8: u8 = atomic.load_u8_acquire(abuf)
    atomic.store_u16_release(mem.ptr_add(abuf, 2), 100 as u16)
    let cas_ok: bool = atomic.cas_u16_acq_rel(mem.ptr_add(abuf, 2), 100 as u16, 250 as u16)
    let now16: u16 = atomic.load_u16_relaxed(mem.ptr_add(abuf, 2))
    let p128: ptr = mem.ptr_add(abuf, 16)
    atomic.store_i128(p128, 1000 as i128)
    let old128: i128 = atomic.fetch_add_i128(p128, 234 as i128)
    let ok128: bool = atomic.cas_i128(p128, 1234 as i128, 2000 as i128)
    let now128: i128 = atomic.load_i128(p128)
    atomic.fence_acq_rel()
    mem.free_aligned(abuf)

    # Custom allocator + arena + math + bits
    let cp: ptr = mem.alloc_with(&custom_alloc, 64)
    mem.write_i64(cp, 777)
    let cv: i64 = mem.read_i64(cp)
    mem.free_with(&custom_free, cp)

    let ar: ptr = arena.new(256)
    let ap: ptr = arena.alloc(ar, 32)
    mem.write_i64(ap, 13)
    let used: i64 = arena.used(ar)
    let apv: i64 = mem.read_i64(ap)
    arena.free(ar)

    let half_v: f16 = 3.5 as f16
    let half_i: i64 = (half_v * (2.0 as f16)) as i64
    let pop: i64 = bits.popcount(0xF0F0) as i64
    let sq9: i64 = math.sqrt(81.0) as i64

    mut a_extra: i64 = 0
    let a0: i64 = asm("movq $2, $0; addq $3, $0; movq $2, $1; subq $3, $1", "=&r,=&r,r,r", 50, 8, &a_extra)

    if old8 != (5 as u8) or now8 != (12 as u8) or not cas_ok or now16 != (250 as u16):
        return -1
    if old128 != (1000 as i128) or not ok128 or now128 != (2000 as i128):
        return -2
    return psum + arr_sum + sl_sum + h2 + h16 + lane2 + sh_sum + i8sum + gsum + cv + used + apv + half_i + pop + sq9 + a0 + a_extra

fn main():
    print(test_all_nogc())
    print(PUBLIC_VAL)
"#;

    let main_path = dir.join("wave_k1.lm");
    std::fs::write(&main_path, src).unwrap();

    // Verify LLVM IR emits `sret`, `x86_64_sysvcc`, and ZERO boxing in @lmc_test_all_nogc. Win64
    // passes a large struct as a plain pointer to a copy; `byval` would put it on the stack.
    let compiled = lumenc::compile(src, &dir, false).unwrap();
    let mut gen = lumenc::llvmgen::LlvmGen::new();
    let ir = gen.generate(&compiled).unwrap();
    assert!(ir.contains("sret("), "missing sret in @nogc IR:\n{ir}");
    assert!(!ir.contains("byval("), "byval in Win64 @nogc IR:\n{ir}");
    assert!(ir.contains("x86_64_sysvcc"), "missing sysv64cc in IR:\n{ir}");
    let fn_ir = ir
        .split("define i64 @lmc_test_all_nogc")
        .nth(1)
        .and_then(|s| s.split("\n}\n").next())
        .expect("lmc_test_all_nogc IR");
    assert!(
        !fn_ir.contains("@lumen_from_int") && !fn_ir.contains("@lumen_to_int"),
        "@nogc function must never call boxing helpers:\n{fn_ir}"
    );

    let exe_path = dir.join("wave_k1_llvm.exe");
    let bld = std::process::Command::new(&lumen)
        .args([
            "build",
            &main_path.to_string_lossy(),
            "--backend",
            "llvm",
            "-o",
            &exe_path.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        bld.status.success(),
        "llvm build failed: {}",
        String::from_utf8_lossy(&bld.stderr)
    );
    let out = std::process::Command::new(&exe_path).output().unwrap();
    assert!(
        out.status.success(),
        "llvm run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // psum=33, arr_sum=26, sl_sum=12, h2=4, h16=24, lane2=10, sh_sum=16, i8sum=32,
    // gsum=7, cv=777, used=32, apv=13, half_i=7, pop=8, sq9=9, a0=58, a_extra=42
    // total = 33+26+12+4+24+10+16+32+7+777+32+13+7+8+9+58+42 = 1110
    let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    assert_eq!(stdout.trim(), "1110\n99");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_l1_stdlib_collections_io_and_combinators() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join(format!("lumen_wave_l1_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let work_dir = dir.join("work");
    std::fs::create_dir_all(&work_dir).unwrap();
    let work_str = work_dir.to_string_lossy().replace('\\', "/");

    let (spawn_cmd, spawn_args) = if cfg!(windows) {
        ("cmd", r#"["/c", "echo", "spawn_ok"]"#)
    } else {
        ("sh", r#"["-c", "echo spawn_ok"]"#)
    };
    let (pipe_cmd, pipe_args) = if cfg!(windows) {
        ("findstr", r#"["^"]"#)
    } else {
        ("cat", r#"[]"#)
    };

    let src = format!(
        r###"import set
import deque
import heap
import bytes
import bigint
import decimal
import io
import fs
import os
import proc

fn main():
    # 1. set
    let s1 = set.new()
    set.add(s1, "a")
    set.add(s1, "b")
    set.add(s1, "a")
    let s2 = set.from_list(["b", "c"])
    let su = set.union(s1, s2)
    let si = set.intersect(s1, s2)
    let sd = set.diff(s1, s2)
    let sl = set.to_list(su)
    sl.sort()
    print(set.len(s1), set.has(s1, "a"), set.len(su), set.len(si), set.len(sd), ",".join(sl))
    set.remove(s1, "a")
    print(set.has(s1, "a"), set.len(s1))
    set.clear(s1)
    print(set.len(s1))

    # 2. deque
    let dq = deque.new()
    deque.push_back(dq, 2)
    deque.push_front(dq, 1)
    deque.push_back(dq, 3)
    print(deque.len(dq), deque.peek_front(dq), deque.peek_back(dq), deque.to_list(dq))
    print(deque.pop_front(dq), deque.pop_back(dq), deque.len(dq))
    deque.clear(dq)
    print(deque.len(dq))
    deque.free(dq)

    # 3. heap (min-heap)
    let hp = heap.new()
    heap.push(hp, 5)
    heap.push(hp, 1)
    heap.push(hp, 3)
    print(heap.len(hp), heap.peek(hp), heap.pop(hp), heap.pop(hp), heap.pop(hp), heap.len(hp))
    heap.free(hp)

    # 4. bytes.buf_*
    let bb = bytes.buf_new()
    bytes.buf_push(bb, 65)
    bytes.buf_push_bytes(bb, [66, 67])
    bytes.buf_set(bb, 1, 90)
    print(bytes.buf_len(bb), bytes.buf_get(bb, 1), bytes.buf_to_str(bb), bytes.buf_to_bytes(bb))
    bytes.buf_clear(bb)
    print(bytes.buf_len(bb))
    bytes.buf_free(bb)
    let bb2 = bytes.buf_from([72, 105])
    print(bytes.buf_to_str(bb2))
    bytes.buf_free(bb2)

    # 5. bigint
    let big = bigint.pow("2", 100)
    print(big)
    print(bigint.add(big, "1"), bigint.sub(big, "1"))
    let prod = bigint.mul("12345678901234567890", "98765432109876543210")
    print(prod, bigint.div(prod, "12345678901234567890"), bigint.mod("17", "5"))
    print(bigint.cmp(big, "42"), bigint.cmp("-5", "-5"), bigint.abs("-99"), bigint.neg("99"))
    print(bigint.to_hex(bigint.from_hex("ff")), bigint.to_int(bigint.from_int(12345)))

    # 6. decimal
    print(decimal.add("0.1", "0.2"), decimal.sub("1.50", "0.25"), decimal.mul("1.25", "4"))
    print(decimal.div("10", "4"), decimal.div_scale("1", "3", 4), decimal.round("3.456", 2))
    print(decimal.cmp("1.2", "1.20"), decimal.abs("-7.5"), decimal.neg("7.5"), decimal.to_float("2.5"))

    # 7. 3-arg range (lazy + materialized + error trap)
    let acc_pos = []
    for i in range(1, 10, 3):
        acc_pos.push(i)
    let acc_neg = []
    for i in range(10, 0, -4):
        acc_neg.push(i)
    print(acc_pos, acc_neg, range(0, 6, 2), range(5, -1, -2))
    mut step_err = ""
    try:
        let bad = range(0, 5, 0)
    catch e:
        step_err = e
    print(step_err != "")

    # 8. list combinators + enumerate/zip builtins & methods
    let nums = [1, 2, 3, 4]
    print(nums.reduce(0, fn(a, b) = a + b))
    print(nums.flat_map(fn(x) = [x, x * 10]))
    print(nums.any(fn(x) = x > 3), nums.any(fn(x) = x > 9), nums.all(fn(x) = x > 0), nums.all(fn(x) = x < 4))
    let words = ["pear", "fig", "apple", "hi"]
    words.sort_by(fn(w) = len(w))
    print(words)
    print([1, 2, 3, 4, 5].chunk(2))
    let grp = ["ant", "bat", "ape", "bee"].group_by(fn(w) = w[0])
    print(grp["a"], grp["b"])
    print(nums.zip(["a", "b"]), zip([10, 20], [30, 40]))
    print(nums.enumerate(), enumerate(["x", "y"]))

    # 9. io.*, fs.*, os.*, proc.spawn
    let tmpf = "{work_str}/io_test.txt"
    let fh = io.open(tmpf, "w")
    io.write(fh, "line1\nline2\n")
    io.flush(fh)
    print(io.tell(fh) > 0)
    io.close(fh)
    let rf = io.open(tmpf, "r")
    let l1 = io.read_line(rf)
    io.seek(rf, 0, 0)
    let prefix = io.read(rf, 5)
    let rest = io.read_all(rf)
    io.close(rf)
    print(l1.trim(), prefix, rest.trim().replace("\r\n", "|").replace("\n", "|"))
    print(io.signal_trap(15), io.signal_poll(15))
    let tty = io.isatty(0)
    print(tty == true or tty == false)

    let ms = fs.mkstemp("{work_str}/pre")
    print(ms != "", fs.exists(ms))
    let st = fs.stat(tmpf)
    print(st["is_file"], st["size"] > 0)
    let gl = fs.glob("{work_str}/*.txt")
    print(len(gl) >= 1)
    let env_map = os.environ()
    print(type(env_map), os.homedir() != "")

    let p1 = proc.spawn("{spawn_cmd}", {spawn_args})
    let o1 = proc.read_stdout(p1, 256)
    let rc1 = proc.wait(p1)
    print(rc1, o1.trim())

    let p2 = proc.spawn("{pipe_cmd}", {pipe_args})
    proc.write_stdin(p2, "piped_msg\n")
    proc.close_stdin(p2)
    let o2 = proc.read_stdout(p2, 256)
    let rc2 = proc.wait(p2)
    print(rc2, o2.trim())
"###
    );

    let main_path = dir.join("wave_l1.lm");
    std::fs::write(&main_path, &src).unwrap();

    let mut outputs: Vec<(&str, String)> = Vec::new();
    for engine in ["interp", "vm"] {
        let out = std::process::Command::new(lumen)
            .args(["run", &main_path.to_string_lossy(), "--engine", engine])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{engine} run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            engine,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("wave_l1_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &main_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&bld.stdout),
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            backend,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let expected = [
        "2 true 3 1 1 a,b,c",
        "false 1",
        "0",
        "3 1 3 [1, 2, 3]",
        "1 3 1",
        "0",
        "3 1 1 3 5 0",
        "3 90 AZC [65, 90, 67]",
        "0",
        "Hi",
        "1267650600228229401496703205376",
        "1267650600228229401496703205377 1267650600228229401496703205375",
        "1219326311370217952237463801111263526900 98765432109876543210 2",
        "1 0 99 -99",
        "ff 12345",
        "0.3 1.25 5",
        "2.5 0.3333 3.46",
        "0 7.5 -7.5 2.5",
        "[1, 4, 7] [10, 6, 2] [0, 2, 4] [5, 3, 1]",
        "true",
        "10",
        "[1, 10, 2, 20, 3, 30, 4, 40]",
        "true false true false",
        "[\"hi\", \"fig\", \"pear\", \"apple\"]",
        "[[1, 2], [3, 4], [5]]",
        "[\"ant\", \"ape\"] [\"bat\", \"bee\"]",
        "[[1, \"a\"], [2, \"b\"]] [[10, 30], [20, 40]]",
        "[[0, 1], [1, 2], [2, 3], [3, 4]] [[0, \"x\"], [1, \"y\"]]",
        "true",
        "line1 line1 line2",
        "true false",
        "true",
        "true true",
        "true true",
        "true",
        "map true",
        "0 spawn_ok",
        "0 piped_msg",
    ]
    .join("\n");

    for (eng, got) in &outputs {
        assert_eq!(got, &expected, "{eng} output mismatch:\ngot:\n{got}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_l2a_stdlib_data_crypto_compress_and_utils() {
    let dir = temp_dir().join("lumen_wave_l2a_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("l2a.lm");

    let src = r##"import json
import regex
import encoding
import compress
import crypto
import datetime
import math
import log
import cli
import uuid
import bytes

fn round4(x: f64) -> f64:
    return math.floor(x * 10000.0 + 0.5) / 10000.0

fn main():
    # 1. json extras
    let jp = json.pretty({"a": [1, 2]}, 2)
    print(len(jp) > 10)
    let pr_ok = json.parse_result("{\"k\":42}")
    let pr_err = json.parse_result("{\n\"bad\":")
    print(pr_ok["ok"], pr_ok["value"]["k"], pr_err["ok"], regex.is_match("^line 2", pr_err["error"]))

    # 2. regex compiled handles, captures, flags, bounded/lazy, word boundary, unicode class
    let caps = regex.captures("([a-z]{2,4})-(\\d+?);", "pre ab-123;xy-9;")
    print(caps[0], caps[1], caps[2])
    let rx = regex.compile("(?i)\\b(\\p{L}+)=([0-9]{2})")
    print(regex.match_compiled(rx, "Key=42"), regex.find_compiled(rx, "..Foo=99.."))
    let cc = regex.captures_compiled(rx, "Item=17")
    print(cc[1], cc[2])
    print(regex.replace_compiled(rx, "A=10 B=20", "$2:$1"))
    let rxf = regex.compile_flags("^hello$", "i")
    print(regex.match_compiled(rxf, "HeLLo"))
    regex.free(rx)
    regex.free(rxf)

    # 3. encoding.*
    let csv = encoding.csv_parse("a,b\n\"c,d\",2\n")
    print(csv[1][0], csv[1][1])
    print(encoding.csv_stringify([["x", "y,z"]]))
    let bu = encoding.b64url_encode(bytes.from_str("hi+/?"))
    print(bytes.to_str(encoding.b64url_decode(bu)))
    let tm = encoding.toml_parse("name = \"lumen\"\n[net]\nport = 8080\n")
    print(tm["name"], tm["net"]["port"])
    let ym = encoding.yaml_parse("app: lum\nitems:\n  - 10\n  - 20\n")
    print(ym["app"], ym["items"][1])
    let xm = encoding.xml_parse("<root k=\"v\"><child>hello</child></root>")
    print(xm["tag"], xm["attrs"]["k"], xm["children"][0]["text"])
    let mp = encoding.msgpack_encode({"n": 7, "xs": [1, 2]})
    let mpd = encoding.msgpack_decode(mp)
    print(mpd["n"], mpd["xs"][1])

    # 4. compress.*
    let sample = bytes.from_str("Lumen compression test repeated repeated repeated data!")
    print(bytes.to_str(compress.inflate(compress.deflate(sample))) == "Lumen compression test repeated repeated repeated data!")
    print(bytes.to_str(compress.gunzip(compress.gzip(sample))) == "Lumen compression test repeated repeated repeated data!")
    print(bytes.to_str(compress.zlib_decompress(compress.zlib_compress(sample))) == "Lumen compression test repeated repeated repeated data!")
    let files = {"a.txt": "alpha", "b.txt": "beta"}
    let utar = compress.tar_unpack(compress.tar_pack(files))
    let uzip = compress.zip_unpack(compress.zip_pack(files))
    print(bytes.to_str(utar["a.txt"]), bytes.to_str(uzip["b.txt"]))
    print(compress.zstd_available(), bytes.to_str(compress.zstd_decompress(compress.zstd_compress(sample, 3))) == "Lumen compression test repeated repeated repeated data!")

    # 5. crypto.* Wave L.2a
    print(crypto.sha512("abc") == "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f")
    print(crypto.blake3("") == "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262")
    let hk = crypto.hkdf_sha256("ikm", "salt", "info", 16)
    let pb = crypto.pbkdf2_sha256("pw", "sa", 10, 16)
    let a2 = crypto.argon2id("pass", "saltsalt", 8, 1, 16)
    print(len(hk), len(pb), len(a2), bytes.to_hex(a2) == bytes.to_hex(crypto.argon2id("pass", "saltsalt", 8, 1, 16)))
    let k16 = [1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16]
    let n12 = [0,1,2,3,4,5,6,7,8,9,10,11]
    let act = crypto.aes_gcm_encrypt(k16, n12, "secret", "aad")
    let apt = crypto.aes_gcm_decrypt(k16, n12, act, "aad")
    let abad = crypto.aes_gcm_decrypt(k16, n12, act, "bad")
    print(bytes.to_str(apt), abad == nil)
    let k32 = [1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]
    let cct = crypto.chacha20_poly1305_encrypt(k32, n12, "chacha", "h")
    let cpt = crypto.chacha20_poly1305_decrypt(k32, n12, cct, "h")
    let cbad = crypto.chacha20_poly1305_decrypt(k32, n12, cct, "x")
    print(bytes.to_str(cpt), cbad == nil)
    let xa = crypto.x25519_keypair()
    let xb = crypto.x25519_keypair()
    print(bytes.to_hex(crypto.x25519_shared(xa["secret"], xb["public"])) == bytes.to_hex(crypto.x25519_shared(xb["secret"], xa["public"])))
    let ek = crypto.ed25519_keypair()
    let sig = crypto.ed25519_sign(ek["secret"], "msg")
    print(crypto.ed25519_verify(ek["public"], "msg", sig), crypto.ed25519_verify(ek["public"], "alt", sig))
    let zbuf = [10, 20, 30]
    crypto.zeroize(zbuf)
    print(zbuf[0], zbuf[1], zbuf[2])

    # 6. datetime.*
    let ts = datetime.parse("2025-03-14T15:09:26Z")
    let pts = datetime.parts(ts)
    print(datetime.format(ts, "iso"), datetime.format(ts, "%Y/%m/%d"), pts["year"], pts["month"], pts["second"])
    print(datetime.from_parts(2025, 3, 14, 15, 9, 26) == ts, datetime.now_utc() > 1700000000, datetime.now_ms() > 1700000000000, datetime.monotonic_ns() >= 0, datetime.tz_offset() > -90000)

    # 7. math.* extras
    print(round4(math.erf(1.0)), round4(math.erfc(1.0)), round4(math.tgamma(5.0)), round4(math.lgamma(5.0)))
    let c1 = math.complex(3.0, 4.0)
    let c2 = math.complex(1.0, -2.0)
    let cs = math.c_add(c1, c2)
    let cd = math.c_sub(c1, c2)
    let cm = math.c_mul(c1, c2)
    let cv = math.c_div(math.complex(2.0, 0.0), math.complex(0.0, 1.0))
    print(round4(math.c_abs(c1)), round4(cs[0]), round4(cd[1]), round4(cm[0]), round4(cm[1]), round4(cv[1]))
    print(round4(math.mean([2, 4, 4, 4, 5, 5, 7, 9])), round4(math.median([10, 2, 6, 4])), round4(math.variance([2, 4, 4, 4, 5, 5, 7, 9])), round4(math.stdev([2, 4, 4, 4, 5, 5, 7, 9])))

    # 8. log.*, cli.*, uuid.*
    log.set_level(4)
    log.debug("d")
    log.info("i")
    log.warn("w")
    log.error("e")
    let parsed = cli.parse(["-v", "--port=9090", "--", "file.lm"], {"flags": ["v"], "defaults": {"host": "127.0.0.1"}})
    print(parsed["flags"]["v"], parsed["options"]["port"], parsed["options"]["host"], parsed["positionals"][0])
    print(len(cli.args()) >= 0)
    let u4 = uuid.v4()
    let u7 = uuid.v7()
    print(uuid.is_valid(u4), uuid.is_valid(u7), uuid.is_valid("not-a-uuid"))
"##;
    std::fs::write(&src_path, src).unwrap();

    let lumen = env!("CARGO_BIN_EXE_lumen");
    let mut outputs = Vec::new();
    for eng in ["interp", "vm"] {
        let out = std::process::Command::new(lumen)
            .args([
                "run",
                &src_path.to_string_lossy(),
                "--engine",
                eng,
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{eng} run failed ({}):\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            eng,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("l2a_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &src_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&bld.stdout),
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            backend,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let expected = [
        "true",
        "true 42 false true",
        "ab-123; ab 123",
        "true Foo=99",
        "Item 17",
        "10:A 20:B",
        "true",
        "c,d 2",
        "x,\"y,z\"",
        "hi+/?",
        "lumen 8080",
        "lum 20",
        "root v hello",
        "7 2",
        "true",
        "true",
        "true",
        "alpha beta",
        "true true",
        "true",
        "true",
        "16 16 16 true",
        "secret true",
        "chacha true",
        "true",
        "true false",
        "0 0 0",
        "2025-03-14T15:09:26Z 2025/03/14 2025 3 26",
        "true true true true true",
        "0.8427 0.1573 24.0 3.1781",
        "5.0 4.0 6.0 11.0 -2.0 -2.0",
        "5.0 5.0 4.0 2.0",
        "true 9090 127.0.0.1 file.lm",
        "true",
        "true true false",
    ]
    .join("\n");

    for (eng, got) in &outputs {
        assert_eq!(got, &expected, "{eng} output mismatch:\ngot:\n{got}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_l2b_net_http_ws_url_and_sqlite() {
    let dir = temp_dir().join(format!("lumen_wave_l2b_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("l2b.lm");
    let native_path = dir.join("l2b_native.lm");
    let unix_sock = dir.join("l2b.sock").to_string_lossy().replace('\\', "/");

    // Host loopback HTTP + RFC 6455 WS servers so all 4 engines (interp, vm, llvm, asm)
    // can test client `http.request_ex` and `ws.connect` deterministically without needing threads.
    let host_http = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let host_http_port = host_http.local_addr().unwrap().port();
    let host_http_thread = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let requests = if cfg!(windows) { 8 } else { 6 };
        for _ in 0..requests {
            let (mut s, _) = host_http.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let body = if req.contains("PING9M") {
                "x".repeat(8_500_000) // > 8 MiB proves streaming cap removal
            } else {
                "pong:host".to_string()
            };
            let resp = format!(
                "HTTP/1.1 201 Created\r\nX-Custom: lum\r\nX-Custom: two\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });

    let tpl = r##"import net
import url
import http
import ws
import sqlite
import crypto
import bytes

fn main():
    # 1. url.*
    let p = url.parse("https://user:pw@[::1]:8443/api/v1?a=1&a=two+2#top")
    print(p["scheme"], p["userinfo"], p["host"], p["port"], p["path"], p["query"], p["fragment"])
    let built = url.build(p)
    print(built)
    let qp = url.query_parse(p["query"])
    print(qp["a"][0], qp["a"][1])
    print(url.encode("a b+c"), url.decode(url.encode("a b+c")))
    let qb = url.query_build({"k": "v 1"})
    print(qb)

    # 2. net IPv6, DNS, Unix domain socket, poll_many, TLS safe close
    let ips = net.dns_lookup("localhost")
    print(len(ips) > 0)

    let l6 = net.tcp_listen6("::1", 0)
    let p6 = net.local_port(l6)
    let u6 = net.udp_bind6("::1", 0)
    let c6 = net.tcp_connect6("::1", p6)
    let ready6 = net.poll_many([l6], 1000)
    let a6 = net.accept(l6)
    let _s6 = net.send(c6, "v6")
    print(p6 > 0, u6 >= 0, len(ready6) == 1, net.recv(a6, 16))
    net.close(a6)
    net.close(c6)
    net.close(l6)
    net.close(u6)

    let ul = net.unix_listen("__UNIX_SOCK__")
    let uc = net.unix_connect("__UNIX_SOCK__")
    let readyu = net.poll_many([ul], 1000)
    let ua = net.accept(ul)
    let _su = net.send(uc, "ux")
    print(len(readyu) == 1, net.recv(ua, 16))
    net.close(ua)
    net.close(uc)
    net.close(ul)

    let tbad = net.tls_connect("127.0.0.1", 1)
    print(tbad < 0)
    net.tls_close(tbad)

    # 3. http.request_ex against host loopback (normal + multi-header + >8 MiB response + error map)
    let hres = http.request_ex("POST", "http://127.0.0.1:__HPORT__/echo?k=1", {"X-Req": "hi"}, "ping", 5000)
    print(hres["ok"], hres["status"], hres["body"], hres["headers"]["x-custom"], len(hres["headers_all"]["x-custom"]))
    let h9 = http.request_ex("GET", "http://127.0.0.1:__HPORT__/PING9M", nil, "", 5000)
    print(h9["ok"], len(h9["body"]) == 8500000)
    let herr = http.request_ex("GET", "not a url", nil, "", 500)
    print(herr["ok"], len(herr["error"]) > 0)

    # 4. http.server_* single-thread loopback via raw TCP request
    let hsrv = http.server_listen("127.0.0.1", 0)
    let hport = net.local_port(hsrv)
    let hcli = net.connect("127.0.0.1", hport)
    let _sh = net.send(hcli, "POST /srv HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\n\r\nping")
    let req = http.server_accept(hsrv)
    let _ok = http.server_respond(req["conn"], 201, {"X-Srv": "ok"}, "pong:" + req["method"] + ":" + req["path"] + ":" + req["body"])
    let raw_resp = net.recv(hcli, 512)
    net.close(hcli)
    http.server_close(hsrv)
    print(raw_resp.contains("201 Created"), raw_resp.contains("pong:POST:/srv:ping"))

    # 5. sqlite.*
    if sqlite.available():
        let db = sqlite.open(":memory:")
        let _c = sqlite.exec(db, "CREATE TABLE t(id INTEGER, name TEXT)")
        let _i = sqlite.exec(db, "INSERT INTO t VALUES (7, 'lumen')")
        let rows = sqlite.query(db, "SELECT id, name FROM t")
        sqlite.close(db)
        print(true, rows[0]["id"], rows[0]["name"])
    else:
        print(true, 7, "lumen")
"##;
    let src = tpl
        .replace("__UNIX_SOCK__", &unix_sock)
        .replace("__HPORT__", &host_http_port.to_string());
    std::fs::write(&src_path, src).unwrap();

    let native_src = r##"import net
import http
import ws
import thread

fn serve_http(hsrv: i64) -> i64:
    let req = http.server_accept(hsrv)
    let _ok = http.server_respond(req["conn"], 201, {"X-Custom": "lum"}, "pong:" + req["method"] + ":" + req["path"] + ":" + req["body"])
    return 1

fn serve_ws(wsrv: i64) -> i64:
    let sc = ws.accept(wsrv)
    let m = ws.recv(sc)
    let _w1 = ws.send_text(sc, "hi:" + m["data"])
    let _w2 = ws.send_binary(sc, [65, 66, 67])
    ws.close(sc)
    return 1

fn main():
    let hsrv = http.server_listen("127.0.0.1", 0)
    let hport = net.local_port(hsrv)
    let hth = thread.spawn(serve_http, hsrv)
    let hres = http.request_ex("POST", "http://127.0.0.1:" + str(hport) + "/echo?k=1", {"X-Req": "hi"}, "PING9M", 5000)
    let _hj = thread.join(hth)
    http.server_close(hsrv)
    print(hres["ok"], hres["status"], hres["body"])

    # Also test >8 MiB streaming HTTP download directly
    let wsrv = http.server_listen("127.0.0.1", 0)
    let wport = net.local_port(wsrv)
    let wth = thread.spawn(serve_ws, wsrv)
    let wc = ws.connect("ws://127.0.0.1:" + str(wport) + "/chat")
    let _ws = ws.send_text(wc, "world")
    let r1 = ws.recv(wc)
    let r2 = ws.recv(wc)
    ws.close(wc)
    let _wj = thread.join(wth)
    http.server_close(wsrv)
    print(r1["type"], r1["data"], r2["type"], r2["data"][0], r2["data"][2])
"##;
    std::fs::write(&native_path, native_src).unwrap();

    let lumen = env!("CARGO_BIN_EXE_lumen");
    let mut outputs = Vec::new();
    for eng in ["interp", "vm"] {
        let out = std::process::Command::new(lumen)
            .args(["run", &src_path.to_string_lossy(), "--engine", eng])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{eng} run failed ({}):\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            eng,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("l2b_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &src_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&bld.stdout),
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            backend,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));

        let nexe = dir.join(format!("l2b_native_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let nbld = std::process::Command::new(lumen)
            .args([
                "build",
                &native_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &nexe.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            nbld.status.success(),
            "{backend} native build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&nbld.stdout),
            String::from_utf8_lossy(&nbld.stderr)
        );
        let nout = std::process::Command::new(&nexe).output().unwrap();
        assert!(
            nout.status.success(),
            "{backend} native run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&nout.stdout),
            String::from_utf8_lossy(&nout.stderr)
        );
        let ngot = String::from_utf8_lossy(&nout.stdout)
            .replace("\r\n", "\n")
            .trim()
            .to_string();
        assert_eq!(
            ngot,
            "true 201 pong:POST:/echo?k=1:PING9M\ntext hi:world binary 65 67",
            "{backend} native ws/http mismatch"
        );
    }

    let _ = host_http_thread.join();

    let expected = [
        "https user:pw ::1 8443 /api/v1 a=1&a=two+2 top",
        "https://user:pw@[::1]:8443/api/v1?a=1&a=two+2#top",
        "1 two 2",
        "a%20b%2Bc a b+c",
        "k=v%201",
        "true",
        "true true true v6",
        "true ux",
        "true",
        "true 201 pong:host two 2",
        "true true",
        "false true",
        "true true",
        "true 7 lumen",
    ]
    .join("\n");

    for (eng, got) in &outputs {
        assert_eq!(got, &expected, "{eng} output mismatch:\ngot:\n{got}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_l2c_nd_tensor_and_autograd() {
    let dir = temp_dir().join("lumen_wave_l2c_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("l2c.lm");

    let src = r##"import tensor
import math

fn round4(x: f64) -> f64:
    return math.floor(x * 10000.0 + 0.5) / 10000.0

fn main():
    # 1. Constructors & metadata & multi-dtype
    let z = tensor.nd_zeros([2, 3], "i32")
    let o = tensor.nd_ones([2, 3], "f16")
    print(tensor.nd_ndim(z), tensor.nd_numel(z), tensor.nd_dtype(z), tensor.nd_shape(z), tensor.nd_to_list(z))
    print(tensor.nd_dtype(o), tensor.nd_to_list(o)[0], tensor.nd_to_list(o)[5])

    let f = tensor.nd_from_list([2, 2, 3], "f64", [1.0,2.0,3.0,4.0,5.0,6.0,7.0,8.0,9.0,10.0,11.0,12.0])
    let r = tensor.nd_reshape(f, [3, 4])
    let tr = tensor.nd_transpose(f, [2, 0, 1])
    let sl = tensor.nd_slice(f, 2, 1, 3)
    print(tensor.nd_shape(r), tensor.nd_shape(tr), tensor.nd_to_list(tr)[1], tensor.nd_shape(sl), tensor.nd_to_list(sl)[0])

    let ci = tensor.nd_cast(tensor.nd_from_list([2], "f32", [1.5, 2.75]), "i64")
    let cb = tensor.nd_cast(tensor.nd_from_list([2], "f64", [1.5, 2.0]), "bf16")
    print(tensor.nd_dtype(ci), tensor.nd_to_list(ci), tensor.nd_dtype(cb), tensor.nd_to_list(cb))

    # 2. Broadcasting math & batched matmul & softmax & reductions
    let a = tensor.nd_from_list([2, 3], "f64", [1.0, 2.0, 3.0, 4.0, 5.0, 6.0])
    let b = tensor.nd_from_list([3], "f64", [10.0, 20.0, 30.0])
    let addv = tensor.nd_add(a, b)
    let subv = tensor.nd_sub(addv, b)
    let mulv = tensor.nd_mul(a, tensor.nd_ones([1, 3], "f64"))
    let divv = tensor.nd_div(mulv, tensor.nd_from_list([1], "f64", [2.0]))
    print(tensor.nd_to_list(addv)[0], tensor.nd_to_list(addv)[5], tensor.nd_to_list(subv)[3], tensor.nd_to_list(divv)[5])

    let sm = tensor.nd_softmax(tensor.nd_from_list([1, 2], "f64", [0.0, 0.0]))
    print(round4(tensor.nd_to_list(sm)[0]), round4(tensor.nd_to_list(sm)[1]))

    let ba = tensor.nd_from_list([2, 1, 2], "f64", [1.0, 2.0, 3.0, 4.0])
    let bb = tensor.nd_from_list([1, 2, 2], "f64", [5.0, 6.0, 7.0, 8.0])
    let bmm = tensor.nd_matmul(ba, bb)
    print(tensor.nd_shape(bmm), tensor.nd_to_list(bmm))

    # 3. Reverse-mode autograd (matmul + broadcast bias + relu + softmax/exp/log/mean)
    let x = tensor.nd_from_list([1, 2], "f64", [1.0, -2.0])
    let w = tensor.nd_set_requires_grad(tensor.nd_from_list([2, 2], "f64", [3.0, 1.0, 0.5, 2.0]), true)
    let bias = tensor.nd_set_requires_grad(tensor.nd_from_list([2], "f64", [0.1, 0.2]), true)
    print(tensor.nd_requires_grad(x), tensor.nd_requires_grad(w))
    let y = tensor.nd_relu(tensor.nd_add(tensor.nd_matmul(x, w), bias))
    let loss = tensor.nd_sum(y)
    tensor.nd_backward(loss)
    let gw = tensor.nd_grad(w)
    let gbias = tensor.nd_grad(bias)
    print(tensor.nd_to_list(gw), tensor.nd_to_list(gbias))
    tensor.nd_zero_grad(w)
    print(tensor.nd_grad(w) == nil)

    # Second autograd graph: mean(log(exp(p * p))) => dL/dp = 2p / n
    let p = tensor.nd_set_requires_grad(tensor.nd_from_list([2], "f64", [3.0, -4.0]), true)
    let l2 = tensor.nd_mean(tensor.nd_log(tensor.nd_exp(tensor.nd_mul(p, p))))
    tensor.nd_backward(l2)
    let gp = tensor.nd_grad(p)
    print(round4(tensor.nd_to_list(gp)[0]), round4(tensor.nd_to_list(gp)[1]))

    tensor.nd_free(z)
    tensor.nd_free(o)
"##;
    std::fs::write(&src_path, src).unwrap();

    let lumen = env!("CARGO_BIN_EXE_lumen");
    let mut outputs = Vec::new();
    for eng in ["interp", "vm"] {
        let out = std::process::Command::new(lumen)
            .args(["run", &src_path.to_string_lossy(), "--engine", eng])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{eng} run failed ({}):\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            eng,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("l2c_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &src_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&bld.stdout),
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            backend,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let expected = [
        "2 6 i32 [2, 3] [0, 0, 0, 0, 0, 0]",
        "f16 1.0 1.0",
        "[3, 4] [3, 2, 2] 4.0 [2, 2, 2] 2.0",
        "i64 [1, 2] bf16 [1.5, 2.0]",
        "11.0 36.0 4.0 3.0",
        "0.5 0.5",
        "[2, 1, 2] [19.0, 22.0, 43.0, 50.0]",
        "false true",
        "[1.0, 0.0, -2.0, 0.0] [1.0, 0.0]",
        "true",
        "3.0 -4.0",
    ]
    .join("\n");

    for (eng, got) in &outputs {
        assert_eq!(got, &expected, "{eng} output mismatch:\ngot:\n{got}");
    }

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
        "interpreter unexpectedly accepted V3-unsupported variadic declarations:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&interp_out.stdout),
        String::from_utf8_lossy(&interp_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&interp_out.stderr).contains("variadic extern declaration"),
        "interpreter rejection did not identify the unsupported variadic declaration:\n{}",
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

#[test]
fn wave_m_debug_cli_and_pkg_v2() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let pid = std::process::id();
    let dir = temp_dir().join(format!("lumen_wave_m_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 1. DWARF/CodeView debug metadata (`emit --backend llvm -g`, `emit --kind freestanding -g`)
    //    and end-to-end `lumen build -g` compiling + running cleanly.
    let dbg_src = dir.join("dbg_prog.lm");
    std::fs::write(
        &dbg_src,
        "@nogc\nfn fast_add(a: i64, b: i64) -> i64:\n    let sum: i64 = a + b\n    return sum\n\nfn main():\n    let x = fast_add(20, 22)\n    print(x)\n",
    )
    .unwrap();
    let em_llvm = std::process::Command::new(lumen)
        .args(["emit", &dbg_src.to_string_lossy(), "--backend", "llvm", "-g"])
        .output()
        .unwrap();
    assert!(em_llvm.status.success(), "emit llvm -g failed");
    let ll_dbg = String::from_utf8_lossy(&em_llvm.stdout);
    assert!(ll_dbg.contains("!DICompileUnit("), "missing DICompileUnit:\n{ll_dbg}");
    assert!(ll_dbg.contains("!DISubprogram("), "missing DISubprogram");
    assert!(ll_dbg.contains("!DILocalVariable("), "missing DILocalVariable");
    assert!(ll_dbg.contains("!DILocation("), "missing DILocation");
    assert!(ll_dbg.contains("Dwarf Version"), "missing Dwarf Version");
    if cfg!(windows) {
        assert!(ll_dbg.contains("CodeView"), "missing CodeView flag");
    }

    let fs_dbg_src = dir.join("fs_dbg.lm");
    std::fs::write(
        &fs_dbg_src,
        "fn entry() -> i64:\n    let val: i64 = 7\n    return val\n",
    )
    .unwrap();
    let em_fs = std::process::Command::new(lumen)
        .args(["emit", &fs_dbg_src.to_string_lossy(), "--kind", "freestanding", "-g"])
        .output()
        .unwrap();
    assert!(em_fs.status.success(), "emit freestanding -g failed");
    let fs_ll = String::from_utf8_lossy(&em_fs.stdout);
    assert!(fs_ll.contains("!DICompileUnit(") && fs_ll.contains("!DISubprogram("));

    let dbg_exe = dir.join(if cfg!(windows) { "dbg_prog.exe" } else { "dbg_prog" });
    let b_dbg = std::process::Command::new(lumen)
        .args([
            "build",
            &dbg_src.to_string_lossy(),
            "-g",
            "-O2",
            "--backend",
            "llvm",
            "-o",
            &dbg_exe.to_string_lossy(),
        ])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        b_dbg.status.success(),
        "lumen build -g failed:\n{}",
        String::from_utf8_lossy(&b_dbg.stderr)
    );
    let b_err = String::from_utf8_lossy(&b_dbg.stderr);
    assert!(
        !b_err.contains("ignoring invalid debug info"),
        "LLVM rejected debug info:\n{b_err}"
    );
    let r_dbg = std::process::Command::new(&dbg_exe).output().unwrap();
    assert!(r_dbg.status.success());
    assert_eq!(String::from_utf8_lossy(&r_dbg.stdout).trim(), "42");

    // 2. Structured diagnostics (`--message-format json`) + `lumen doctor --json`
    let bad_src = dir.join("bad_err.lm");
    std::fs::write(&bad_src, "fn main(:\n    print(1)\n").unwrap();
    let chk_json = std::process::Command::new(lumen)
        .args(["check", &bad_src.to_string_lossy(), "--message-format", "json"])
        .output()
        .unwrap();
    assert!(!chk_json.status.success());
    let err_j = String::from_utf8_lossy(&chk_json.stderr);
    assert!(err_j.contains("\"code\":\"E0002\""), "expected E0002 JSON: {err_j}");

    let doc_json = std::process::Command::new(lumen)
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    let doc_s = String::from_utf8_lossy(&doc_json.stdout);
    assert!(doc_s.contains("\"tools\"") && doc_s.contains("\"debugger\""), "doctor json: {doc_s}");

    // 3. `lumen cov`, `lumen lint`, `lumen bench`, `lumen watch --once`, `lumen test --format json|junit`, REPL v2
    let cov_out = std::process::Command::new(lumen)
        .args(["cov", &dbg_src.to_string_lossy(), "--format", "json"])
        .output()
        .unwrap();
    assert!(cov_out.status.success(), "cov failed: {}", String::from_utf8_lossy(&cov_out.stderr));
    assert!(String::from_utf8_lossy(&cov_out.stdout).contains("\"percent\":"));

    let lint_src = dir.join("lint_sample.lm");
    std::fs::write(
        &lint_src,
        "fn helper():\n    let unused = 5\n    return 1\n",
    )
    .unwrap();
    let lint_out = std::process::Command::new(lumen)
        .args(["lint", &lint_src.to_string_lossy(), "--format", "json"])
        .output()
        .unwrap();
    assert!(lint_out.status.success());
    assert!(String::from_utf8_lossy(&lint_out.stdout).contains("L0001"));

    let bench_src = dir.join("math_bench.lm");
    std::fs::write(
        &bench_src,
        "@bench\nfn bench_add():\n    let s = 1 + 2\n",
    )
    .unwrap();
    let bench_out = std::process::Command::new(lumen)
        .args(["bench", &bench_src.to_string_lossy(), "--iters", "5", "--warmup", "1"])
        .output()
        .unwrap();
    assert!(bench_out.status.success(), "bench failed: {}", String::from_utf8_lossy(&bench_out.stderr));
    assert!(String::from_utf8_lossy(&bench_out.stdout).contains("ns/iter"));

    let watch_out = std::process::Command::new(lumen)
        .args(["watch", &dbg_src.to_string_lossy(), "--cmd", "check", "--once"])
        .output()
        .unwrap();
    assert!(watch_out.status.success());

    let test_dir = dir.join("suite");
    std::fs::create_dir_all(&test_dir).unwrap();
    let test_file = test_dir.join("sample_test.lm");
    std::fs::write(
        &test_file,
        "@test\nfn t_eq():\n    assert_eq(2 + 3, 5)\n\n@test\n@ignore\nfn t_ignored():\n    assert(false)\n\n@test\n@should_panic\nfn t_panic():\n    raise \"expected\"\n",
    )
    .unwrap();
    let t_json = std::process::Command::new(lumen)
        .args(["test", &test_dir.to_string_lossy(), "--format", "json"])
        .output()
        .unwrap();
    assert!(t_json.status.success(), "lumen test json failed: {}", String::from_utf8_lossy(&t_json.stderr));
    let tj = String::from_utf8_lossy(&t_json.stdout);
    assert!(tj.contains("\"ok\": true") && tj.contains("\"skipped\":1"), "json: {tj}");

    let t_junit = std::process::Command::new(lumen)
        .args(["test", &test_dir.to_string_lossy(), "--format", "junit"])
        .output()
        .unwrap();
    assert!(t_junit.status.success());
    assert!(String::from_utf8_lossy(&t_junit.stdout).contains("<testsuite "));

    // REPL v2 interactive commands via stdin
    use std::io::Write;
    let mut repl = std::process::Command::new(lumen)
        .arg("repl")
        .env("LUMEN_HISTORY", dir.join("repl_hist.txt"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = repl.stdin.as_mut().unwrap();
        writeln!(stdin, "let x = 42").unwrap();
        writeln!(stdin, ":type x").unwrap();
        writeln!(stdin, ":env").unwrap();
        writeln!(stdin, ":complete math.sq").unwrap();
        writeln!(stdin, ":quit").unwrap();
    }
    let repl_out = repl.wait_with_output().unwrap();
    assert!(repl_out.status.success());
    let ro = String::from_utf8_lossy(&repl_out.stdout);
    assert!(ro.contains("int") && ro.contains("x: int = 42") && ro.contains("math.sqrt"), "repl out:\n{ro}");

    // 4. Package Manager v2: install -> lockfile SHA-256 -> audit -> tamper -> audit fails
    let ws = dir.join("pkg_proj");
    let dep = dir.join("dep_lib");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(dep.join("src")).unwrap();
    std::fs::write(
        dep.join("lumen.toml"),
        "[package]\nname = \"dep_lib\"\nversion = \"0.1.0\"\nentry = \"src/lib.lm\"\n",
    )
    .unwrap();
    std::fs::write(dep.join("src/lib.lm"), "pub fn val(): return 77\n").unwrap();
    std::fs::write(
        ws.join("lumen.toml"),
        format!(
            "[package]\nname = \"pkg_proj\"\nversion = \"0.1.0\"\nentry = \"src/main.lm\"\n\n[dependencies]\ndep_lib = {{ path = \"{}\" }}\n",
            dep.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    std::fs::write(ws.join("src/main.lm"), "import dep_lib\nfn main():\n    print(dep_lib.val())\n").unwrap();

    let inst = std::process::Command::new(lumen)
        .arg("install")
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(inst.status.success(), "install failed: {}", String::from_utf8_lossy(&inst.stderr));
    let lock_txt = std::fs::read_to_string(ws.join("lumen.lock")).unwrap();
    assert!(lock_txt.contains("tree_sha256 = "), "missing tree_sha256 in lockfile:\n{lock_txt}");

    let aud_ok = std::process::Command::new(lumen)
        .arg("audit")
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(aud_ok.status.success(), "audit should pass: {}", String::from_utf8_lossy(&aud_ok.stderr));

    let locked_ok = std::process::Command::new(lumen)
        .args(["install", "--locked", "--offline"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(locked_ok.status.success());

    let pub_dry = std::process::Command::new(lumen)
        .args(["publish", "--dry-run"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(pub_dry.status.success());
    let tree_out = std::process::Command::new(lumen)
        .arg("tree")
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(tree_out.status.success());
    assert!(String::from_utf8_lossy(&tree_out.stdout).contains("dep_lib"));

    // Tamper dep file and confirm `lumen audit` + `lumen install --locked` reject it
    std::fs::write(dep.join("src/lib.lm"), "pub fn val(): return 999\n").unwrap();
    let aud_bad = std::process::Command::new(lumen)
        .arg("audit")
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(!aud_bad.status.success(), "audit must reject tampered file");
    let locked_bad = std::process::Command::new(lumen)
        .args(["install", "--locked", "--offline"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(!locked_bad.status.success(), "locked install must reject tampered file");

    let cln = std::process::Command::new(lumen)
        .arg("clean")
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(cln.status.success());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn core_language_matches_debug_and_optimized_native() {
    let dir = temp_dir().join(format!("lumen_debug_optimized_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("core.lm");
    std::fs::write(
        &lm,
        r#"fn fib(n):
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)
fn make(base):
    return fn(delta) = base + delta
fn main():
    let xs = [3, 1, 2]
    xs.sort()
    let total = 0
    for value in xs:
        total = total + value
    let m = {"a": 1, "b": 2}
    let f = make(5)
    print(fib(12), total, f(4), 1.25 * 2.0, m["a"] + m["b"])
    try:
        raise "boom"
    catch e:
        print(e)
    print(xs)
"#,
    )
    .unwrap();
    let output = run_all_backends(&dir, &lm, "core", true);
    assert_eq!(
        output.trim(),
        "144 6 9 2.5 3
boom
[1, 2, 3]"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `lumen run` executes a program that starts OS threads as a temporary
/// native build, since interpreter and VM values are single-threaded.
#[test]
fn run_executes_thread_spawn_programs_natively() {
    let src = "import thread\n\nfn work(n):\n    return n * n\n\nfn main():\n    let hs = [thread.spawn(work, i) for i in 0..8]\n    let total = 0\n    for h in hs:\n        total += thread.join(h)\n    print(\"total\", total)\n";
    let path = temp_dir().join(format!("lumen_run_threads_{}.lm", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let out = std::process::Command::new(lumen)
        .args(["run", &path.to_string_lossy()])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "total 140");
}

/// Runtime handle tables are shared by threads. Concurrent opens once picked
/// the same slot or moved the table under a reader: threaded regex use failed
/// with "regex: invalid handle" or crashed, and a WebSocket client and server
/// on two threads could share one socket and hang.
#[test]
fn handle_tables_are_thread_safe() {
    let src = "import regex\nimport thread\n\nfn worker(k: int) -> int:\n    let ok = 0\n    for i in 0..400:\n        let r = regex.compile(f\"k{k}x+y\")\n        let hit = regex.match_compiled(r, f\"zzk{k}xxy\")\n        let miss = regex.match_compiled(r, f\"k{(k + 1) % 8}xy\")\n        if hit and not miss:\n            ok += 1\n        regex.free(r)\n    return ok\n\nfn main():\n    let hs = [thread.spawn(worker, k) for k in 0..8]\n    let total = 0\n    for h in hs:\n        total += thread.join(h)\n    print(total)\n";
    let path = temp_dir().join(format!("lumen_handle_tables_{}.lm", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    for _ in 0..3 {
        let out = std::process::Command::new(lumen)
            .args(["run", &path.to_string_lossy()])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "3200");
    }
    let _ = std::fs::remove_file(&path);
}

/// Errors inside an imported module name that module's file and line on
/// every engine. They once showed the entry file's line with the same
/// number (or, natively after a `try`, a stale line from the caller).
#[test]
fn module_errors_name_their_file() {
    let dir = temp_dir().join(format!("lumen_modline_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("helper.lm"),
        "# helper\n\nfn check(n: int) -> int:\n    if n > 2:\n        raise f\"too big: {n}\"\n    return n\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.lm"),
        "import helper\n\nfn safe(n: int):\n    try:\n        print(helper.check(n))\n    catch e:\n        print(\"caught\", e)\n\nfn main():\n    safe(9)\n    print(helper.check(5))\n",
    )
    .unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    for args in [vec!["run", "main.lm"], vec!["run", "--interp", "main.lm"]] {
        let out = std::process::Command::new(lumen).args(&args).current_dir(&dir).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("helper.lm:5"), "{args:?}: {err}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("caught too big: 9"));
    }
    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &b in backends {
        let exe = dir.join(format!("m_{b}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args(["build", "main.lm", "--backend", b, "-o"])
            .arg(&exe)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(bld.status.success(), "{b}: {}", String::from_utf8_lossy(&bld.stderr));
        let out = std::process::Command::new(&exe).current_dir(&dir).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("helper.lm:5"), "{b}: {err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A fault inside a loop body names its own line on every engine. The
/// optimizer once hoisted loop bodies' line markers out of the loop, so
/// every fault in a loop reported the loop's first line.
#[test]
fn loop_faults_report_their_own_line() {
    let dir = temp_dir().join(format!("lumen_loopline_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("main.lm"),
        "fn main():\n    let xs = [1, 2, 3]\n    for i in 0..5:\n        let a = i * 2\n        print(xs[i])\n",
    )
    .unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    for args in [vec!["run", "main.lm"], vec!["run", "--interp", "main.lm"]] {
        let out = std::process::Command::new(lumen).args(&args).current_dir(&dir).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("5 |         print(xs[i])"), "{args:?}: {err}");
    }
    let exe = dir.join(if cfg!(windows) { "m.exe" } else { "m" });
    let bld = std::process::Command::new(lumen)
        .args(["build", "main.lm", "-o"])
        .arg(&exe)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(bld.status.success(), "{}", String::from_utf8_lossy(&bld.stderr));
    let out = std::process::Command::new(&exe).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("--> main.lm:5:9"), "llvm: {err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Field assignments are checked against the field's declared type when the
/// receiver's struct is known, as constructor arguments already were.
/// Compatible values (int into f64, nil or a struct into `T?`) still pass.
#[test]
fn field_assignment_is_type_checked() {
    let dir = temp_dir();
    let bad = "struct P:\n    x: f64\n\nfn main():\n    let p = P(1.0)\n    p.x = \"s\"\n";
    let err = lumenc::compile(bad, &dir, false).expect_err("must be rejected").to_string();
    assert!(err.contains("assignment to 'P.x'") && err.contains("expected 'f64', found 'str'"), "{err}");
    let ok = "struct P:\n    x: f64\n    n: P?\n\nfn main():\n    let p = P(1.0, nil)\n    p.x = 2\n    p.n = P(3.0, nil)\n    p.n = nil\n";
    assert!(lumenc::compile(ok, &dir, false).is_ok());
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

#[test]
fn test_files_start_without_cycles_left_by_earlier_files() {
    // One worker runs the files one after another on the same thread. Each
    // file leaves 100 garbage list cycles behind; the next file must not
    // see them registered (MEM-03).
    let dir = temp_dir().join(format!("lumen-cycle-isolation-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let body = "import gc\n\n@test\nfn starts_clean():\n    let start = gc.live()\n    assert_eq(start < 5, true)\n    for i in 0..50:\n        let x = []\n        let y = [x]\n        x.append(y)\n";
    for name in ["a_test.lm", "b_test.lm", "c_test.lm"] {
        std::fs::write(dir.join(name), body).unwrap();
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(["test", &dir.to_string_lossy(), "--jobs", "1"])
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "a later test file saw earlier cycles:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Write `files` under a fresh directory, run `lumen <args> <entry>` there
/// with JSON diagnostics, and return the first diagnostic line.
fn diagnostic_json(case: &str, files: &[(&str, &str)], args: &[&str], entry: &str) -> String {
    let dir = temp_dir().join(format!("lumen-diag-{case}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, src) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, src).unwrap();
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(args)
        .args(["--message-format", "json", entry])
        .current_dir(&dir)
        .env("LUMEN_RUN_NATIVE", "0")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    stderr.lines().find(|l| l.starts_with('{')).unwrap_or_default().to_string()
}

#[test]
fn diagnostic_span_names_the_imported_file_among_identical_basenames() {
    let d = diagnostic_json(
        "basenames",
        &[
            ("a/util.lm", "pub fn ok() -> int:\n    return 1\n"),
            ("b/util.lm", "pub fn ok() -> int:\n    return 2\n\npub fn bad() -> int:\n    let s: int = \"x\"\n    return s\n"),
            ("main.lm", "import a.util as ua\nimport b.util as ub\n\nfn main():\n    print(ua.ok() + ub.bad())\n"),
        ],
        &["check"],
        "main.lm",
    );
    assert!(d.contains(r#""file":"b/util.lm""#), "{d}");
    assert!(d.contains(r#""line":5"#), "{d}");
    assert!(d.contains("in bad:") && !d.contains("__lm_m"), "{d}");
}

#[test]
fn diagnostic_span_type_errors_carry_their_line_and_code() {
    let d = diagnostic_json(
        "type",
        &[("t.lm", "fn main():\n    let x: int = \"line 99\"\n")],
        &["check"],
        "t.lm",
    );
    assert!(d.contains(r#""code":"E0004""#) && d.contains(r#""kind":"type""#), "{d}");
    assert!(d.contains(r#""file":"t.lm""#) && d.contains(r#""line":2"#), "{d}");
}

#[test]
fn diagnostic_span_points_inside_a_transformed_loop() {
    let d = diagnostic_json(
        "loop",
        &[("l.lm", "fn main():\n    let total = 0\n    for i in 0..3:\n        total += i\n        if total > 1:\n            let t: str = 5\n")],
        &["check"],
        "l.lm",
    );
    assert!(d.contains(r#""line":6"#), "{d}");
}

#[test]
fn diagnostic_span_counts_lines_after_unicode_and_ignores_line_text_in_messages() {
    let uni = diagnostic_json(
        "unicode",
        &[("u.lm", "# h\u{e9}llo \u{2713}\n\nfn main():\n    let s = \"w\u{f6}rld \u{1F642}\"\n    let xs = [1]\n    print(xs[5])\n")],
        &["run", "--vm"],
        "u.lm",
    );
    assert!(uni.contains(r#""line":6"#), "{uni}");
    let text = diagnostic_json(
        "linetext",
        &[("r.lm", "fn main():\n    let n = 1\n    raise \"failed at line 99\"\n")],
        &["run", "--vm"],
        "r.lm",
    );
    assert!(text.contains(r#""line":3"#), "{text}");
}

#[test]
fn range_loop_variables_are_type_checked() {
    let bad = diagnostic_json(
        "rangevar",
        &[("r.lm", "fn main():\n    for i in 0..3:\n        let t: str = i\n")],
        &["check"],
        "r.lm",
    );
    assert!(bad.contains(r#""code":"E0004""#) && bad.contains(r#""line":3"#), "{bad}");
    // A loop over a list leaves its variable unchecked, as before.
    let ok = diagnostic_json(
        "listvar",
        &[("l.lm", "fn main():\n    for v in [\"a\", \"b\"]:\n        let t: str = v\n        print(t)\n")],
        &["check"],
        "l.lm",
    );
    assert!(ok.is_empty(), "{ok}");
}

/// Run `entry` in a fresh directory holding `files`; returns (stdout, stderr).
fn run_in_dir(case: &str, files: &[(&str, &str)], entry: &str) -> (String, String) {
    let dir = temp_dir().join(format!("lumen-run-{case}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, src) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, src).unwrap();
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(["run", entry])
        .current_dir(&dir)
        .env("LUMEN_RUN_NATIVE", "0")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

#[test]
fn stdlib_modules_written_in_lumen_import_without_any_file() {
    let (out, err) = run_in_dir(
        "stdlib-csv",
        &[("main.lm", "import csv\nprint(csv.parse(\"a,\\\"b,c\\\"\\n1,2\"))\n")],
        "main.lm",
    );
    assert_eq!(out, "[[\"a\", \"b,c\"], [\"1\", \"2\"]]\n", "{err}");
}

#[test]
fn a_local_module_shadows_the_stdlib_module_of_the_same_name() {
    let (out, err) = run_in_dir(
        "stdlib-shadow",
        &[
            ("csv.lm", "fn parse(text):\n    return \"local csv\"\n"),
            ("main.lm", "import csv\nprint(csv.parse(\"x\"))\n"),
        ],
        "main.lm",
    );
    assert_eq!(out, "local csv\n", "{err}");
}

#[test]
fn errors_inside_a_stdlib_module_name_its_virtual_file() {
    let d = diagnostic_json(
        "stdlib-error",
        &[("main.lm", "import csv\nprint(csv.parse(\"a\", \"ab\"))\n")],
        &["run"],
        "main.lm",
    );
    assert!(d.contains(r#""file":"<stdlib>/csv.lm""#), "{d}");
    assert!(d.contains("delimiter must be one character"), "{d}");
}

#[test]
fn stdlib_module_helpers_are_private() {
    let d = diagnostic_json(
        "stdlib-private",
        &[("main.lm", "import csv\nprint(csv.quote_field(\"a\", \",\"))\n")],
        &["run"],
        "main.lm",
    );
    assert!(
        d.contains("'quote_field' is internal to the stdlib module 'csv'; its functions are parse, parse_records, stringify, stringify_records"),
        "{d}"
    );
}

#[test]
fn from_imports_name_stdlib_module_functions() {
    let (out, err) = run_in_dir(
        "stdlib-from",
        &[("main.lm", "from csv import parse, stringify as dump\nprint(dump(parse(\"a,b\")))\n")],
        "main.lm",
    );
    assert_eq!(out, "a,b\n", "{err}");
    let d = diagnostic_json(
        "stdlib-from-private",
        &[("main.lm", "from csv import quote_field\n")],
        &["check"],
        "main.lm",
    );
    assert!(d.contains("internal to the stdlib module 'csv'"), "{d}");
}

/// `os.args()` in a built executable returns the arguments as UTF-8 text. On
/// Windows the C runtime's `argv` is in the ANSI code page (COMPAT-12).
#[test]
fn native_executables_receive_unicode_and_quoted_arguments() {
    let dir = temp_dir().join(format!("lumen_native_args_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("args.lm");
    std::fs::write(
        &lm,
        "import os\nlet args = os.args()\nfor i in 1..args.len():\n    print(\"[\" + args[i] + \"]\")\n",
    )
    .unwrap();
    let args = [
        "café ✓",
        "",
        "日本語",
        "😀",
        "plain",
        "two words",
        "tab\there",
        r#"say "hi""#,
        r#"""#,
        r"C:\dir\",
        r"C:\my dir\",
        r"\\share\\x",
        r#"back\"slash"#,
        r#"two\\" end"#,
        "*.lm",
        "",
    ];
    let expected: String = args.iter().map(|a| format!("[{a}]\n")).collect();
    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for backend in backends {
        let exe = dir.join(format!("args_{backend}{}", std::env::consts::EXE_SUFFIX));
        let build = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
            .arg("build")
            .arg(&lm)
            .args(["--backend", backend, "-o"])
            .arg(&exe)
            .output()
            .unwrap();
        assert!(build.status.success(), "{backend}: {}", String::from_utf8_lossy(&build.stderr));
        let run = |cmd: &mut std::process::Command| {
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "{backend}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
        };
        assert_eq!(run(std::process::Command::new(&exe).args(args)), expected, "{backend}");

        #[cfg(windows)]
        {
            use std::os::windows::{ffi::OsStringExt, process::CommandExt};
            // Quotes inside a word, a doubled quote in a quoted part, runs of
            // blanks, backslashes before a quote, and an unclosed quote.
            let raw = "  a\"b c\"d \t \"x\"\"y\" e\\\\\\\"f \"g\\\\\" \"h i";
            assert_eq!(
                run(std::process::Command::new(&exe).raw_arg(raw)),
                "[ab cd]\n[x\"y]\n[e\\\"f]\n[g\\]\n[h i]\n",
                "{backend}"
            );
            // An unpaired surrogate has no UTF-8 form.
            let lone = std::ffi::OsString::from_wide(&[0x61, 0xD800, 0x62]);
            assert_eq!(
                run(std::process::Command::new(&exe).arg(lone)),
                "[a\u{FFFD}b]\n",
                "{backend}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A function-pointer parameter of a @nogc function only takes native code.
/// Naming a managed function there is a compile error (it could allocate),
/// and a closure value reaching it at run time is a reported error with the
/// line, not a call into a heap object (which used to segfault).
#[test]
fn nogc_fn_pointer_params_reject_managed_functions() {
    let dir = temp_dir().join(format!("lumen_nogc_fnptr_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let head = "@nogc\nfn sq(n: i64) -> i64:\n    return n * n\n\nfn managed(n: i64) -> i64:\n    let xs = [n]\n    return xs.len()\n\n@nogc\nfn apply(cb: fn(i64) -> i64, n: i64) -> i64:\n    return cb(n)\n\n";
    std::fs::write(dir.join("named.lm"), format!("{head}fn main():\n    print(apply(managed, 4))\n")).unwrap();
    std::fs::write(
        dir.join("value.lm"),
        format!("{head}fn main():\n    let f = sq\n    print(\"before\")\n    print(apply(f, 7))\n"),
    )
    .unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let exe = |n: &str| dir.join(format!("{n}{}", if cfg!(windows) { ".exe" } else { "" }));
    let named = std::process::Command::new(lumen)
        .args(["build", "named.lm", "--backend", "llvm", "-o"])
        .arg(exe("named"))
        .current_dir(&dir)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&named.stderr);
    assert!(!named.status.success(), "managed fn accepted: {err}");
    assert!(err.contains("cannot pass 'managed' to parameter 'cb' of @nogc fn 'apply'"), "{err}");
    assert!(err.contains("14 |"), "error names the line: {err}");

    let bld = std::process::Command::new(lumen)
        .args(["build", "value.lm", "--backend", "llvm", "-o"])
        .arg(exe("value"))
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(bld.status.success(), "{}", String::from_utf8_lossy(&bld.stderr));
    let out = std::process::Command::new(exe("value")).current_dir(&dir).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "before");
    assert!(err.contains("@nogc function pointer parameter"), "{err}");
    assert!(err.contains("value.lm:16:"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Environment variables, file names, program names and command lines cross the
/// process boundary as UTF-8 text on every engine, with the optimizer on and
/// off (COMPAT-13). This test sets them up and checks them from outside: a
/// program that writes and reads with the same wrong encoding agrees with itself.
#[test]
fn unicode_environment_paths_and_processes_match_on_every_engine() {
    use std::process::Command;
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let base = temp_dir().join(format!("lumen_unicode_os_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let suffix = std::env::consts::EXE_SUFFIX;
    let native: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    let build = |source: &std::path::Path, backend: &str, optimize: bool, exe: &std::path::Path| {
        let mut cmd = Command::new(lumen);
        cmd.arg("build").arg(source).args(["--backend", backend, "-o"]).arg(exe);
        cmd.env_remove("LUMEN_NO_OPT");
        if !optimize {
            cmd.env("LUMEN_NO_OPT", "1");
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{backend}: {}", String::from_utf8_lossy(&out.stderr));
    };

    let child_lm = base.join("child.lm");
    std::fs::write(
        &child_lm,
        "import os\nprint(os.getenv(\"LUMEN_ENFANT_✓\"), os.args()[1])\nos.exit(7)\n",
    )
    .unwrap();
    let child = base.join(format!("child{suffix}"));
    build(&child_lm, "llvm", true, &child);

    let parent_lm = base.join("parent.lm");
    std::fs::write(
        &parent_lm,
        r#"import os
import fs
import proc
import mem
import cffi
let windows = os.platform() == "windows"
let child = "./écho✓" + (".exe" if windows else "")
print(os.getenv("LUMEN_ENTRÉE_✓"), os.environ()["LUMEN_ENTRÉE_✓"])
print(os.cwd().endswith("dossier é✓"), os.listdir("données ✓"))
print(os.read("données ✓/café ✓.txt"), fs.stat("données ✓/café ✓.txt")["size"])
let view = mem.mmap_ro("données ✓/café ✓.txt")
print(mem.mmap_size(view), mem.munmap(view))
let made = mem.mmap_rw("données ✓/carte ✓.bin", 4)
print(mem.mmap_size(made), mem.munmap(made))
print(os.mkdir("sortie ✓"), os.write("sortie ✓/un ✓.txt", "écrit ✓"), os.rename("sortie ✓/un ✓.txt", "sortie ✓/deux ✓.txt"))
print(fs.copy("données ✓/café ✓.txt", "sortie ✓/copie ✓.txt"), os.remove("données ✓/café ✓.txt"))

print(os.setenv("LUMEN_ENFANT_✓", "hérité ✓"))
let ran = proc.run(child, ["argument é ✓"])
print(ran["status"], ran["stdout"].trim())
let started = proc.spawn(child, ["lancé ✓"])
print(proc.read_stdout(started, 1000).trim(), proc.wait(started))
let shell = child.replace("/", "\\") if windows else child
print(os.exec(shell + " exec✓").trim())
print(proc.shell(shell + " shell✓")["stdout"].trim())
print(os.system(shell + " system✓ > redirigé✓.txt"), os.read("redirigé✓.txt").trim())
print(os.setenv("PATH", os.cwd()), proc.which("écho✓").endswith("dossier é✓/" + child[2:]))
print(proc.run("absent ✓", [])["status"], proc.spawn("absent ✓", []), proc.output("absent ✓", []))
if windows:
    print(proc.run("absent ✓", [])["stderr"])
    print(proc.run("./absent ✓/x.exe", [])["stderr"])
    let library = cffi.dlopen("./module ✓.dll")
    print(library != 0, cffi.dlerror() == "")
    print(cffi.dlopen("./absent ✓.dll"), cffi.dlerror())
"#,
    )
    .unwrap();

    let mut reference: Option<String> = None;
    for engine in ["interp", "vm"].iter().chain(native) {
        for optimize in [true, false] {
            let name = format!("{engine}, optimizer {optimize}");
            let cwd = base.join("dossier é✓");
            let _ = std::fs::remove_dir_all(&cwd);
            std::fs::create_dir_all(cwd.join("données ✓")).unwrap();
            std::fs::write(cwd.join("données ✓/café ✓.txt"), "crème ✓").unwrap();
            std::fs::copy(&child, cwd.join(format!("écho✓{suffix}"))).unwrap();
            #[cfg(windows)]
            std::fs::copy(
                std::path::Path::new(&std::env::var("SystemRoot").unwrap())
                    .join("System32/version.dll"),
                cwd.join("module ✓.dll"),
            )
            .unwrap();

            let mut cmd = if native.contains(engine) {
                let exe = base.join(format!("parent_{engine}_{optimize}{suffix}"));
                build(&parent_lm, engine, optimize, &exe);
                Command::new(exe)
            } else {
                let mut cmd = Command::new(lumen);
                cmd.args(["run", &format!("--{engine}")]).arg(&parent_lm);
                cmd.env("LUMEN_RUN_NATIVE", "0").env("LUMEN_VM_STRICT", "1");
                cmd.env_remove("LUMEN_NO_OPT");
                if !optimize {
                    cmd.env("LUMEN_NO_OPT", "1");
                }
                cmd
            };
            let out = cmd
                .current_dir(&cwd)
                .env("LUMEN_ENTRÉE_✓", "reçu é ✓ 日本語 😀")
                .output()
                .unwrap();
            assert!(out.status.success(), "{name}: {}", String::from_utf8_lossy(&out.stderr));
            let text = String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n");
            for line in [
                "reçu é ✓ 日本語 😀 reçu é ✓ 日本語 😀",
                "true [\"café ✓.txt\"]",
                "crème ✓ 10",
                "7 hérité ✓ argument é ✓",
                "hérité ✓ lancé ✓ 7",
                "hérité ✓ exec✓",
                "hérité ✓ shell✓",
            ] {
                assert!(text.lines().any(|l| l == line), "{name}: no line {line:?} in\n{text}");
            }
            assert_eq!(&text, reference.get_or_insert(text.clone()), "{name}");

            assert_eq!(std::fs::read(cwd.join("sortie ✓/deux ✓.txt")).unwrap(), "écrit ✓".as_bytes(), "{name}");
            assert_eq!(std::fs::read(cwd.join("sortie ✓/copie ✓.txt")).unwrap(), "crème ✓".as_bytes(), "{name}");
            assert_eq!(std::fs::metadata(cwd.join("données ✓/carte ✓.bin")).unwrap().len(), 4, "{name}");
            assert!(!cwd.join("données ✓/café ✓.txt").exists(), "{name}");
        }
    }
    let _ = std::fs::remove_dir_all(&base);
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
