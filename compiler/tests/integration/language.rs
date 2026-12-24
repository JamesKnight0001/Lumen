//! Syntax and values.

use super::*;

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
fn closures_made_in_functions_read_the_current_top_level_value() {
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
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "2 2 2");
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
        stdout.lines().any(|line| line.ends_with("lumen> 2 2")),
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

/// People write what their last language had. The error names Lumen's form.
#[test]
fn words_of_other_languages_name_the_lumen_form() {
    let cases = [
        ("def f(x):\n    return x\n", "`fn f(x):`", false),
        ("async def f(x):\n    return x\n", "`fn f(x):`", false),
        ("function f() {\n}\n", "`fn f(x):`", false),
        ("class P:\n    x: int\n", "`struct P:`", false),
        ("let f = lambda x: x + 1\n", "`fn(x) = x + 1`", false),
        ("let f = lambda: 1\n", "`fn(x) = x + 1`", false),
        ("let f = (x) => x\n", "`fn(x) = x + 1`", false),
        ("try:\n    print(1)\nexcept e:\n    print(2)\n", "`catch e:`", false),
        ("try:\n    print(1)\ncatch:\n    print(2)\n", "`catch e:`", false),
        ("let x = 1\nif x == 2:\n    print(1)\nelsif x == 1:\n    print(2)\n", "`elif`", false),
        ("let d = {1: 2}\ndel d[1]\n", "`m.remove(key)`", false),
        ("with open(\"a\") as f:\n    print(f)\n", "`defer f.close()`", false),
        ("let x = nil\nprint(x is nil)\n", "`==`", false),
        ("print \"a\"\n", "`print(x)`", false),
        ("throw \"a\"\n", "`raise`", false),
        ("int x = 1\n", "`let x = 1`", false),
        ("let x = 1\nswitch x:\n    print(1)\n", "`match x:`", false),
        ("for (let i = 0; i < 3; i += 1):\n    print(i)\n", "`for i in 0..n:`", false),
        ("let x = 1\nif x == 1 {\n    print(1)\n}\n", "without braces", false),
        ("let i = 1\ni++\nprint(i)\n", "`i += 1`", false),
        ("let i = 1\ni--\nprint(i)\n", "`i -= 1`", false),
        ("// text\nprint(1)\n", "`#`", false),
        ("print(true && false)\n", "`and`", false),
        ("print(true || false)\n", "`or`", false),
        ("print(!true)\n", "`not`", false),
        ("let x = None\n", "`nil`", true),
        ("print(null)\n", "`nil`", true),
        ("print(True)\n", "`true`", true),
        ("print(isinstance(1, 2))\n", "`type(x)`", true),
        ("print(list(1..3))\n", "`xs.copy()`", true),
        ("if __name__ == \"x\":\n    print(1)\n", "`main()`", true),
    ];
    let dir = temp_dir().join(format!("lumen_other_words_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lumen = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen")).args(args).current_dir(&dir).output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let mut wrong = Vec::new();
    for (src, wanted, at_run_time) in cases {
        std::fs::write(dir.join("a.lm"), src).unwrap();
        let mut runs = vec![vec!["check", "a.lm"], vec!["run", "a.lm"]];
        if at_run_time {
            runs.push(vec!["run", "--interp", "a.lm"]);
        }
        for args in runs {
            let (ok, err) = lumen(&args);
            if ok || !err.contains(wanted) {
                wrong.push(format!("{args:?} of\n{src}{err}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // The words stay free for names, and other mistakes get no such help.
    std::fs::write(dir.join("a.lm"), "let this = 1\nlet var = this\nprint(var)\nlet x = 1 2\n").unwrap();
    let (_, err) = lumen(&["check", "a.lm"]);
    assert!(err.contains("expected") && !err.contains("is not a word of Lumen"), "{err}");
    std::fs::write(dir.join("a.lm"), "let this = 1\nlet var = this\nprint(var)\nlet x = [1\n").unwrap();
    let (_, err) = lumen(&["check", "a.lm"]);
    assert!(err.contains("this `[` is never closed; add the missing `]`") && err.contains("a.lm:4:9"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `sorted`, `reversed`, `any` and `all` come without an import, and a name
/// of the program's own always wins.
#[test]
fn prelude_functions_give_way_to_own_names() {
    let files = [
        ("own.lm", "pub fn sorted(xs):\n    return \"mine\"\npub fn other():\n    return sorted([1])\n"),
        ("helper.lm", "pub fn top(xs):\n    return reversed(sorted(xs))\n"),
        ("prelude.lm", "pub fn hi(): return 1\n"),
    ];
    let cases = [
        ("from helper import top\nprint(top([1, 3, 2]), sorted([2, 1]))\n", "[3, 2, 1] [1, 2]"),
        ("from own import *\nprint(sorted([2, 1]), other(), any([true]))\n", "mine mine true"),
        ("import own\nprint(own.sorted([2, 1]), sorted([2, 1]))\n", "mine [1, 2]"),
        ("import prelude\nprint(prelude.hi(), all([true]))\n", "1 true"),
        ("let sorted = 5\nprint(sorted)\n", "5"),
        ("fn any(a, b): return a + b\nprint(any(1, 2))\n", "3"),
    ];
    for (i, (main, wanted)) in cases.iter().enumerate() {
        let mut all = files.to_vec();
        all.push(("main.lm", main));
        let (out, err) = run_in_dir(&format!("prelude_{i}"), &all, "main.lm");
        assert_eq!(out.trim(), *wanted, "{main}{err}");
    }
}

#[test]
fn a_misplaced_yield_names_its_function_and_line() {
    let cases = [
        (
            "fn outer(n):\n    fn inner():\n        yield n\n    return inner()\nprint(outer(1))\n",
            "a function inside another function cannot contain 'yield'; move it out",
            "main.lm:3",
        ),
        (
            "async fn numbers():\n    yield 1\nawait numbers()\n",
            "async fn 'numbers' cannot contain 'yield'",
            "main.lm:2",
        ),
    ];
    for (i, (main, message, line)) in cases.iter().enumerate() {
        let (_, err) = run_in_dir(&format!("yield_{i}"), &[("main.lm", main)], "main.lm");
        assert!(err.contains(message) && err.contains(line), "{err}");
    }
}
