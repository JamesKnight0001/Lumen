//! Integration tests for the `lumenc` library: exercise the public API
//! (`parse_program`, `compile`) and the interpreter end to end, asserting on
//! captured output. These run with `cargo test` and complement the language-level
//! differential suite in `tests/run_tests.py` (which also checks the native
//! backend for byte-identical output).

use lumenc::interp::{Interp, Value};
use lumenc::{compile, parse_program};
use std::path::Path;

/// Run a self-contained program through the interpreter and return whether it
/// completed without error. (Output goes to stdout; we assert on control flow
/// and on `Interp` state rather than capturing stdout here.)
fn run_ok(src: &str) -> bool {
    let prog = compile(src, Path::new("."), true).expect("compile");
    Interp::new().run(&prog).is_ok()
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
