//! Integration tests for the `lumenc` library: exercise the public API
//! (`parse_program`, `compile`) and the interpreter end to end, asserting on
//! captured output. These run with `cargo test` and complement the language-level
//! differential suite in `tests/run_tests.py` (which also checks the native
//! backend for byte-identical output).

use lumenc::interp::{Interp, Value};
use lumenc::{compile, parse_program};
use std::path::Path;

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
    let root = std::env::temp_dir().join(format!("lumen_desktop_template_{}", std::process::id()));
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
        for entry in ["src/main.lm"] {
            let checked = std::process::Command::new(lumen)
                .args(["check", entry])
                .current_dir(&project)
                .output()
                .unwrap();
            assert!(
                checked.status.success(),
                "{entry}: {}",
                String::from_utf8_lossy(&checked.stderr)
            );
        }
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
fn native_raw_integer_results_wrap_at_48_bits() {
    let prog = parse_program("fn add1(x: i64) -> i64:\n    return x + 1\n").unwrap();
    let asm = lumenc::codegen::Codegen::new().generate(&prog).unwrap();
    let raw = asm.split_once("lm_add1.raw:").unwrap().1;
    assert!(raw.contains("shl rax, 16"));
    assert!(raw.contains("sar rax, 16"));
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
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    let dir = std::env::temp_dir();
    let ll = dir.join("lumen_test_saxpy_avx2.ll");
    let asm = dir.join("lumen_test_saxpy_avx2.s");
    std::fs::write(&ll, &ir).unwrap();
    let out = std::process::Command::new(&clang.program)
        .args([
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
    let Some(lld) = lumenc::llvm::find_lld() else {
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
    assert!(
        ir.contains("{ ptr, i64 }"),
        "expected slice fat pointer in IR"
    );

    let exe = std::env::temp_dir().join(if cfg!(windows) {
        "lumen_test_slice_simd.exe"
    } else {
        "lumen_test_slice_simd"
    });
    let ll = std::env::temp_dir().join("lumen_test_slice_simd.ll");
    let rt = std::env::temp_dir().join("lumen_test_slice_simd_rt.c");
    std::fs::write(&ll, &ir).unwrap();
    std::fs::write(&rt, include_str!("../runtime/lumen_rt.c")).unwrap();
    let status = std::process::Command::new(&clang.program)
        .args([
            "-O3",
            "-march=native",
            "-ffast-math",
            "-fuse-ld=lld",
            &format!("--ld-path={}", lld.program.display()),
            "-Wno-override-module",
            "-o",
            &exe.to_string_lossy(),
            &ll.to_string_lossy(),
            &rt.to_string_lossy(),
            "-lm",
        ])
        .arg(if cfg!(windows) { "-lws2_32" } else { "-ldl" })
        .status()
        .unwrap();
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
    let dir = std::env::temp_dir().join(format!("lumen_wavec_{tag}"));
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

    let backends: &[&str] = if cfg!(windows) {
        &["llvm", "asm"]
    } else {
        &["llvm"]
    };
    for backend in backends {
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        let exe_path = dir.join(format!("prog_{backend}{suffix}"));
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
            "{backend} exec failed: {}\nstdout: {}",
            String::from_utf8_lossy(&exe_out.stderr),
            String::from_utf8_lossy(&exe_out.stdout)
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
    let dir = std::env::temp_dir().join("lumen_wavec_nogc_defer");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("prog.lm");
    let exe_path = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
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
    assert!(
        bld.status.success(),
        "{}",
        String::from_utf8_lossy(&bld.stderr)
    );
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

    let fs_root = std::env::temp_dir().join("lumen_wavec_fs_sandbox");
    let _ = std::fs::remove_dir_all(&fs_root);
    let fs_root_str = fs_root.to_string_lossy().replace('\\', "/");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = thread::spawn(move || {
        let request_count = if cfg!(windows) { 6 } else { 4 };
        for _ in 0..request_count {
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
    let dir = std::env::temp_dir().join("lumen_wavec_cli_tools");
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
    assert!(
        gen_txt.contains("FLAG_FAST")
            && gen_txt.contains("struct Rect:")
            && gen_txt.contains("fn rect_area(")
    );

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
    assert!(
        ir.contains("atomicrmw fadd"),
        "missing float atomic add: {ir}"
    );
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
    let dir = std::env::temp_dir().join(format!("lumen_vm_conf_{}", std::process::id()));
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

fn run_all_backends(dir: &Path, lm_file: &Path, stem: &str, check_asm: bool) -> String {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let interp = std::process::Command::new(lumen)
        .args(["run", &lm_file.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        interp.status.success(),
        "interp failed: {}",
        String::from_utf8_lossy(&interp.stderr)
    );
    let expected = String::from_utf8(interp.stdout)
        .unwrap()
        .replace("\r\n", "\n");

    let vm = std::process::Command::new(lumen)
        .args(["run", "--vm", &lm_file.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        vm.status.success(),
        "vm failed: {}",
        String::from_utf8_lossy(&vm.stderr)
    );
    assert_eq!(
        String::from_utf8(vm.stdout).unwrap().replace("\r\n", "\n"),
        expected,
        "vm mismatch"
    );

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

    if check_asm && cfg!(windows) {
        let asm_exe = dir.join(format!("{stem}_asm{suffix}"));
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
fn network_example_matches_native_runtime() {
    let dir = std::env::temp_dir().join(format!("lumen_net_example_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let example = root.join("examples/19_net.lm");
    let output = run_all_backends(&dir, &example, "net_example", true);
    assert_eq!(
        output.trim(),
        concat!(
            "tcp sent bytes: 9\n",
            "tcp readable: true\n",
            "tcp recv: hello tcp\n",
            "tcp reply: ack\n",
            "udp timeout nil: true\n",
            "udp data: ping udp\n",
            "udp from host: 127.0.0.1\n",
            "localhost -> 127.0.0.1"
        )
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn native_proc_run_drains_stdout_and_stderr_without_deadlock() {
    let dir = std::env::temp_dir().join(format!("lumen_proc_pipes_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("proc_pipes.lm");
    std::fs::write(
        &lm,
        r#"fn main():
    let r = proc.run("/usr/bin/timeout", ["5", "/bin/sh", "-c", "head -c 131072 /dev/zero >&2; printf done"])
    print(r["status"], r["ok"], r["stdout"], len(r["stderr"]))
"#,
    )
    .unwrap();
    let output = run_all_backends(&dir, &lm, "proc_pipes", false);
    assert_eq!(output.trim(), "0 true done 131072");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn native_proc_run_retries_interrupted_io_and_waits_for_child_status() {
    let dir = std::env::temp_dir().join(format!("lumen_proc_eintr_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let harness = dir.join("proc_eintr.c");
    let binary = dir.join("proc_eintr");
    std::fs::write(
        &harness,
        r#"#include <signal.h>
#include <sys/time.h>
#include "lumen_rt.c"

static volatile sig_atomic_t alarms;
static void alarm_handler(int signo) {
    (void)signo;
    if (++alarms > 5000) _exit(99);
}

static LumenVal run_child(const char *path, const char *mode) {
    LumenVal args = lumen_list_new(1);
    lumen_list_push(args, lumen_str_new(mode));
    return lumen_proc_run(lumen_str_new(path), args);
}

int main(int argc, char **argv) {
    if (argc == 2 && strcmp(argv[1], "pipes") == 0) {
        char bytes[4096];
        memset(bytes, 'e', sizeof(bytes));
        usleep(40000);
        for (int i = 0; i < 32; i++)
            if (write(STDERR_FILENO, bytes, sizeof(bytes)) != sizeof(bytes)) return 2;
        if (write(STDOUT_FILENO, "done", 4) != 4) return 3;
        return 42;
    }
    if (argc == 2 && strcmp(argv[1], "wait") == 0) {
        close(STDOUT_FILENO);
        close(STDERR_FILENO);
        usleep(200000);
        return 7;
    }
    if (argc == 2 && strcmp(argv[1], "signal") == 0) {
        raise(SIGTERM);
        return 4;
    }

    volatile uint64_t stack_anchor = 0;
    lumen_gc_init((void *)&stack_anchor);
    struct sigaction action = {0};
    action.sa_handler = alarm_handler;
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGALRM, &action, NULL) != 0) return 10;
    struct itimerval timer = {{0, 1000}, {0, 1000}};
    if (setitimer(ITIMER_REAL, &timer, NULL) != 0) return 11;

    LumenVal result = run_child(argv[0], "pipes");
    if (lumen_to_int(lumen_map_get(result, lumen_str_new("status"))) != 42) return 12;
    size_t n = 0;
    const char *out = rt_str_ptr(lumen_map_get(result, lumen_str_new("stdout")), &n);
    if (n != 4 || memcmp(out, "done", 4) != 0) return 13;
    rt_str_ptr(lumen_map_get(result, lumen_str_new("stderr")), &n);
    if (n != 131072 || alarms == 0) return 14;

    sig_atomic_t before_wait = alarms;
    result = run_child(argv[0], "wait");
    if (lumen_to_int(lumen_map_get(result, lumen_str_new("status"))) != 7) return 15;
    if (alarms <= before_wait) return 16;
    result = run_child(argv[0], "signal");
    if (lumen_to_int(lumen_map_get(result, lumen_str_new("status"))) != -1) return 17;
    struct itimerval stopped = {0};
    if (setitimer(ITIMER_REAL, &stopped, NULL) != 0) return 18;
    return 0;
}
"#,
    )
    .unwrap();
    let runtime_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime");
    let compile = std::process::Command::new(
        &lumenc::llvm::find_clang()
            .expect("Clang 15 or newer for native tests")
            .program,
    )
    .args(["-O2", "-pthread", "-I"])
    .arg(runtime_dir)
    .arg(&harness)
    .arg("-o")
    .arg(&binary)
    .args(["-ldl", "-lm"])
    .output()
    .unwrap();
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let output = std::process::Command::new(&binary).output().unwrap();
    assert!(
        output.status.success(),
        "process EINTR harness exited {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn network_poll_zero_timeout_reports_writable_udp_socket() {
    let dir = std::env::temp_dir().join(format!("lumen_net_poll_zero_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("poll_zero.lm");
    std::fs::write(
        &lm,
        "import net\nfn main():\n    let socket = net.udp(\"127.0.0.1\", 0)\n    print(net.poll(socket, 0) != 0)\n    net.close(socket)\n",
    )
    .unwrap();
    let output = run_all_backends(&dir, &lm, "poll_zero", false);
    assert_eq!(output.trim(), "true");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn typed_linux_ffi_runs_in_interpreter_vm_and_native_executable() {
    let dir = std::env::temp_dir().join(format!("lumen_linux_ffi_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("typed_ffi.lm");
    std::fs::write(
        &lm,
        r#"extern "C" from "libm.so.6":
    fn ldexp(x: f64, exp: i64) -> f64
fn main():
    print(ldexp(1.5, 3))
"#,
    )
    .unwrap();
    let output = run_all_backends(&dir, &lm, "typed_ffi", false);
    assert_eq!(output.trim(), "12.0");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_ffi_passes_c_strings_and_managed_buffers() {
    let dir = std::env::temp_dir().join(format!("lumen_linux_ffi_buffers_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("ffi_buffers.lm");
    std::fs::write(
        &lm,
        r#"import cffi
extern "C" from "libc.so.6":
    fn strlen(s: str) -> u64
    fn memset(p: ptr, byte: i32, size: u64) -> ptr
    fn memmove(dst: ptr, src: ptr, size: u64) -> ptr
fn main():
    let buf = cffi.cbuf(8)
    memset(buf, 65, 4)
    memmove(buf, buf, 4)
    print(str(strlen("hello")) + "|" + str(cffi.get_i8(buf, 0)))
"#,
    )
    .unwrap();
    let output = run_all_backends(&dir, &lm, "ffi_buffers", false);
    assert_eq!(output.trim(), "5|65");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_cffi_peek_i16_reads_signed_raw_pointer() {
    let dir = std::env::temp_dir().join(format!("lumen_linux_peek_i16_{}", std::process::id()));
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

#[cfg(target_os = "linux")]
#[test]
fn linux_ffi_keeps_libraries_loaded_for_pointer_returns() {
    let dir = std::env::temp_dir().join(format!("lumen_linux_ffi_lifetime_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let c_file = dir.join("pointer.c");
    let library = dir.join("liblumen_pointer.so");
    std::fs::write(
        &c_file,
        r#"static const char message[] = "kept alive";
const char *lumen_pointer(void) { return message; }
"#,
    )
    .unwrap();
    let compile = std::process::Command::new(
        &lumenc::llvm::find_clang()
            .expect("Clang 15 or newer for native tests")
            .program,
    )
    .args(["-shared", "-fPIC", "-o"])
    .arg(&library)
    .arg(&c_file)
    .output()
    .unwrap();
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let lm = dir.join("ffi_lifetime.lm");
    let source = format!(
        r#"import cffi
extern "C" from "{}":
    fn lumen_pointer() -> ptr
fn main():
    print(cffi.cstr_read(lumen_pointer()))
"#,
        library.display()
    );
    std::fs::write(&lm, source).unwrap();
    let output = run_all_backends(&dir, &lm, "ffi_lifetime", false);
    assert_eq!(output.trim(), "kept alive");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_native_ffi_rejects_aggregate_by_value_signatures() {
    for declaration in [
        "    fn take(value: Record) -> i64\n",
        "    fn give() -> Record\n",
    ] {
        let source = format!(
            "repr(C) struct Record:\n    value: i64\nextern \"C\" from \"fixture\":\n{declaration}fn main():\n    print(1)\n"
        );
        let program = parse_program(&source).unwrap();
        let error = lumenc::llvmgen::LlvmGen::new_for_target(
            lumenc::hosted_target::HostedTarget::LinuxGnuX64,
        )
        .generate(&program)
        .unwrap_err();
        assert!(error.contains("aggregate-by-value"), "{error}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_ffi_raw_returns_struct_layout_and_native_callbacks() {
    let dir = std::env::temp_dir().join(format!("lumen_linux_abi_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let c_file = dir.join("fixture.c");
    let library = dir.join("libfixture.so");
    std::fs::write(
        &c_file,
        r#"
#include <stdint.h>
#include <stdarg.h>
#include <stddef.h>
typedef struct { int8_t tag; double score; int32_t count; } Record;
double raw_double(int64_t n) { return n * 1.25; }
float raw_float(int64_t n) { return n * 0.5f; }
int64_t raw_sum(int64_t count, ...) {
    va_list ap;
    va_start(ap, count);
    int64_t total = 0;
    for (int64_t i = 0; i < count; ++i) total += va_arg(ap, int64_t);
    va_end(ap);
    return total;
}
int64_t check_record(const Record *p, int64_t size) {
    return size == sizeof(Record) && p->tag == -7 && p->score == 2.5 && p->count == 123;
}
int64_t invoke_callback(void *p) {
    typedef int64_t (*Callback)(int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t);
    return ((Callback)p)(1,2,3,4,5,6,7,8);
}
int64_t invoke_callback_repeated(void *p, int64_t count) {
    typedef int64_t (*Callback)(void);
    Callback callback = (Callback)p;
    for (int64_t i = 0; i < count; ++i) callback();
    return count;
}
"#,
    )
    .unwrap();
    let clang = lumenc::llvm::find_clang().expect("clang for Linux ABI fixture");
    let compile = std::process::Command::new(&clang.program)
        .args(["-shared", "-fPIC", "-o"])
        .arg(&library)
        .arg(&c_file)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let source = format!(
        r#"import cffi
import mem
repr(C) struct Record:
    tag: i8
    score: f64
    count: i32
extern "C" from "{}":
    fn check_record(p: *Record, size: i64) -> i64
fn main():
    let lib = cffi.dlopen("{}")
    let args = cffi.cbuf(80)
    cffi.set_i64(args, 0, 6)
    let d = cffi.call_raw(cffi.dlsym(lib, "raw_double"), args, 1, 1)
    let f = cffi.call_raw(cffi.dlsym(lib, "raw_float"), args, 1, 2)
    cffi.set_i64(args, 0, 9)
    for i in 1..10:
        cffi.set_i64(args, i * 8, i)
    let total = cffi.call_raw(cffi.dlsym(lib, "raw_sum"), args, 10, 0)
    let p: *Record = mem.alloc(sizeof(Record))
    p.tag = -7
    p.score = 2.5
    p.count = 123
    print(d, f, total, check_record(p, sizeof(Record)))
    mem.free(p)
    cffi.dlclose(lib)
"#,
        library.display(),
        library.display()
    );
    let lm = dir.join("abi.lm");
    std::fs::write(&lm, source).unwrap();
    let output = run_all_backends(&dir, &lm, "abi", false);
    assert_eq!(output.trim(), "7.5 3.0 45 1");

    // Eight callback arguments exercise register and stack slots in SysV.
    let callback_lm = dir.join("callback.lm");
    std::fs::write(
        &callback_lm,
        format!(
            r#"import cffi
import gc
extern "C" from "{}":
    fn invoke_callback(cb: ptr) -> i64
fn main():
    let base = 100
    let callback = cffi.callback(fn(a,b,c,d,e,f,g,h) = base + a+b+c+d+e+f+g+h)
    gc.collect()
    print(invoke_callback(callback), cffi.callback_free(callback))
"#,
            library.display()
        ),
    )
    .unwrap();
    for optimization in ["0", "2"] {
        let executable = dir.join(format!("callback_o{optimization}"));
        let build = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
            .arg("build")
            .arg(&callback_lm)
            .args(["--backend", "llvm"])
            .env("LUMEN_LLVM_OPT", format!("-O{optimization}"))
            .arg("-o")
            .arg(&executable)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = std::process::Command::new(executable).output().unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "136 true");
    }

    let callback_error_lm = dir.join("callback_error.lm");
    std::fs::write(
        &callback_error_lm,
        format!(
            r#"import cffi
extern "C" from "{}":
    fn invoke_callback_repeated(cb: ptr, count: i64) -> i64
fn fail_callback():
    raise "expected callback failure"
fn main():
    let callback = cffi.callback(fail_callback)
    let count = invoke_callback_repeated(callback, 300)
    print(count, cffi.callback_error(), cffi.callback_free(callback))
"#,
            library.display()
        ),
    )
    .unwrap();
    let executable = dir.join("callback_error");
    let build = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .arg("build")
        .arg(&callback_error_lm)
        .args(["--backend", "llvm"])
        .env("LUMEN_LLVM_OPT", "-O2")
        .arg("-o")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(executable).output().unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "300 expected callback failure true"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn native_network_poll_rejects_invalid_fd_safely() {
    let dir = std::env::temp_dir().join(format!("lumen_net_poll_invalid_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("poll_invalid.lm");
    std::fs::write(
        &lm,
        "import net\nfn main():\n    print(net.poll(1024, 0))\n",
    )
    .unwrap();
    let output = run_all_backends(&dir, &lm, "poll_invalid", false);
    assert_eq!(output.trim(), "-1");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn native_network_poll_retries_eintr_without_shortening_timeout() {
    let dir = std::env::temp_dir().join(format!("lumen_net_poll_eintr_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let harness = dir.join("poll_eintr.c");
    let binary = dir.join("poll_eintr");
    std::fs::write(
        &harness,
        r#"#include <signal.h>
#include <time.h>
#include <unistd.h>
#include "lumen_rt.c"

static void alarm_handler(int signo) { (void)signo; }

static long elapsed_ms(struct timespec start, struct timespec end) {
    return (end.tv_sec - start.tv_sec) * 1000L + (end.tv_nsec - start.tv_nsec) / 1000000L;
}

int main(void) {
    int pipefd[2];
    if (pipe(pipefd) != 0) return 2;
    struct sigaction action = {0};
    action.sa_handler = alarm_handler;
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGALRM, &action, NULL) != 0) return 3;

    struct timespec start, end;
    if (clock_gettime(CLOCK_MONOTONIC, &start) != 0) return 4;
    ualarm(10000, 0);
    LumenVal ready = lumen_net_poll(lumen_from_int(pipefd[0]), lumen_from_int(150));
    if (clock_gettime(CLOCK_MONOTONIC, &end) != 0) return 5;
    close(pipefd[0]);
    close(pipefd[1]);
    long elapsed = elapsed_ms(start, end);
    if (lumen_to_int(ready) != 0) return 6;
    if (elapsed < 125 || elapsed > 2000) return 7;
    return 0;
}
"#,
    )
    .unwrap();
    let runtime_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime");
    let compile = std::process::Command::new(
        &lumenc::llvm::find_clang()
            .expect("Clang 15 or newer for native tests")
            .program,
    )
    .args(["-O2", "-pthread", "-I"])
    .arg(runtime_dir)
    .arg(&harness)
    .arg("-o")
    .arg(&binary)
    .args(["-ldl", "-lm"])
    .output()
    .unwrap();
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let output = std::process::Command::new(&binary).output().unwrap();
    assert!(
        output.status.success(),
        "poll EINTR harness exited {:?}",
        output.status.code()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_e_dlopen_call_raw_and_6arg_closure() {
    let dir = std::env::temp_dir().join(format!("lumen_we_ffi_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("ffi_6arg.lm");
    let (lib, symbol) = if cfg!(windows) {
        ("kernel32.dll", "GetCurrentProcessId")
    } else {
        ("libc.so.6", "getpid")
    };
    let src = format!(
        concat!(
            "import cffi\n",
            "import mem\n",
            "fn make_adder(base):\n",
            "    return fn(a, b, c, d, e, f) = base + a + b + c + d + e + f\n",
            "fn main():\n",
            "    let add10 = make_adder(10)\n",
            "    let s6 = add10(1, 2, 3, 4, 5, 6)\n",
            "    let k32 = cffi.dlopen(\"{lib}\")\n",
            "    let getpid = cffi.dlsym(k32, \"{symbol}\")\n",
            "    let pid = cffi.call_raw(getpid, mem.null(), 0, 0)\n",
            "    let ok_close = cffi.dlclose(k32)\n",
            "    print(f\"{{s6}}|{{pid > 0}}|{{ok_close}}\")\n",
        ),
        lib = lib,
        symbol = symbol
    );
    std::fs::write(&lm, src).unwrap();
    let out = run_all_backends(&dir, &lm, "ffi_6arg", true);
    assert_eq!(out.trim(), "31|true|true");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_e_export_abi_v3_f32_bool_and_extern_lm() {
    if !cfg!(windows) {
        return;
    }
    let dir = std::env::temp_dir().join(format!("lumen_we_dll_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("vecmath.lm");
    let dll = dir.join("vecmath.dll");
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
    let dir = std::env::temp_dir().join(format!("lumen_we_sys_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mmap_file = dir.join("mapped.bin").to_string_lossy().replace('\\', "/");

    std::fs::write(
        dir.join("leaf.lm"),
        "pub fn leaf_val() -> i64:\n    return 77\n",
    )
    .unwrap();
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
    let dir = std::env::temp_dir().join(format!("lumen_we_ng_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("nogc_dispatch.lm");
    let exe = dir.join(if cfg!(windows) {
        "nogc_dispatch.exe"
    } else {
        "nogc_dispatch"
    });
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
    let dir = std::env::temp_dir().join(format!("lumen_wf_f16_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("f16_bf16.lm");
    let exe = dir.join(if cfg!(windows) {
        "f16_bf16.exe"
    } else {
        "f16_bf16"
    });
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
    let dir = std::env::temp_dir().join(format!("lumen_wf_fa_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let lm = root.join("examples/flash_attention_rope.lm");
    let exe = dir.join(if cfg!(windows) {
        "flash_attention_rope.exe"
    } else {
        "flash_attention_rope"
    });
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
    let dir = std::env::temp_dir().join(format!("lumen_wg_vm_{tag}_{}", std::process::id()));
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
    assert!(
        ir.contains("add_vals__i64"),
        "missing monomorphized @nogc fn: {ir}"
    );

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
fn core_language_matches_debug_and_optimized_native() {
    let dir = std::env::temp_dir().join(format!("lumen_debug_optimized_{}", std::process::id()));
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
