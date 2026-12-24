//! Names that are defined nowhere or have no value yet: every command reports
//! them before the program starts.
use std::path::Path;

fn error_of(source: &str) -> String {
    match lumenc::compile(source, Path::new("."), true) {
        Ok(_) => panic!("compiled: {source}"),
        Err(e) => e.to_string().trim_start_matches("compile error: ").to_string(),
    }
}

#[test]
fn an_undefined_name_is_found_before_the_program_runs() {
    for (source, want) in [
        ("fn f():\n    if false:\n        return gone\n", "undefined variable 'gone' - is it spelled correctly and in scope? (line 3)"),
        ("let total = 1\nfn f():\n    return totl\n", "undefined variable 'totl' - did you mean 'total'? (line 3)"),
        ("fn helper() = 1\nprint(helpr())\n", "undefined function 'helpr' - did you mean 'helper'? (line 2)"),
        ("fn f():\n    nope()\n", "undefined function 'nope' - no such function, method, or builtin (line 2)"),
        ("print(True)\n", "undefined variable 'True'; write `true` (line 1)"),
        // The first one in the file, not the first one found.
        ("print(one)\nfn f() = two\n", "undefined variable 'one' - is it spelled correctly and in scope? (line 1)"),
    ] {
        assert_eq!(error_of(source), want, "{source}");
    }
}

#[test]
fn a_function_that_assigns_a_top_level_name_has_its_own() {
    let local = "has no value yet: this function assigns it, so it is local here";
    for (source, name, example, line) in [
        ("let c = 0\nfn f():\n    c += 1\n", "c", "int = 0", 3),
        ("let log = []\nfn f():\n    print(log)\n    log = [1]\n", "log", "list = []", 3),
        ("let s = \"\"\nfn f(xs):\n    for x in xs:\n        s += x\n", "s", "str = \"\"", 4),
        ("struct P:\n    x: int\nimpl P:\n    fn f(self):\n        n = n + self.x\nn = P(1)\n", "n", "any = nil", 5),
    ] {
        let want = format!(
            "variable '{name}' {local}; to change the top-level '{name}' in functions, declare it as \
             `static mut {name}: {example}` (line {line})"
        );
        assert_eq!(error_of(source), want, "{source}");
        // The advice works.
        let declared = format!("static mut {name}: {example}\n");
        let fixed: Vec<&str> = source.lines().filter(|l| !l.starts_with(&format!("let {name} "))).collect();
        let fixed = declared + &fixed.join("\n") + "\n";
        assert!(lumenc::compile(&fixed, Path::new("."), true).is_ok(), "{fixed}");
    }
}

#[test]
fn a_read_that_no_assignment_can_reach_is_an_error() {
    for (source, want) in [
        ("print(x)\nx = 1\n", "variable 'x' has no value yet; it is assigned further down (line 1)"),
        (
            "fn f():\n    let g = fn() = b\n    b = 2\n    return g()\n",
            "variable 'b' has no value where this function is created; assign it above this line (line 2)",
        ),
        (
            "let k = 2\nstatic S: int = k\n",
            "variable 'k' has no value yet: a static gets its value before the top-level statements run",
        ),
    ] {
        assert_eq!(error_of(source), want, "{source}");
    }
}

#[test]
fn a_variable_that_some_path_sets_compiles() {
    for source in [
        "fn f(xs):\n    for x in xs:\n        if x > 1:\n            print(last)\n        last = x\n    return last\n",
        "fn f():\n    try:\n        a = 1\n    catch e:\n        print(a, e)\n",
        "fn f(n):\n    if n > 0:\n        r = 1\n    return r\n",
        "fn f():\n    defer:\n        print(a)\n    a = 1\n",
        "fn f():\n    fact = fn(n) = 1 if n < 2 else n * fact(n - 1)\n    return fact(3)\n",
    ] {
        assert!(lumenc::compile(source, Path::new("."), true).is_ok(), "{source}");
    }
}
