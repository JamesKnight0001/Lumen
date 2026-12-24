//! Calls with the wrong number of arguments, found when compiling.
use std::path::Path;

fn compile(source: &str) -> Result<(), String> {
    lumenc::compile(source, Path::new("."), true).map(|_| ()).map_err(|e| e.to_string())
}

#[test]
fn a_known_function_or_method_refuses_the_wrong_count() {
    let structs = "struct P:\n    x: int\nimpl P:\n    fn m(self, a, b = 1):\n        return a\n";
    for (call, want) in [
        ("len([1], 2)", "function 'len' expects 1 argument(s), got 2"),
        ("str()", "function 'str' expects 1 argument(s), got 0"),
        ("int(\"5\", 10, 2)", "function 'int' expects 1 or 2 argument(s), got 3"),
        ("round(1.5, 1, 2)", "function 'round' expects 1 or 2 argument(s), got 3"),
        ("range(1, 2, 3, 4)", "function 'range' expects 1 to 3 argument(s), got 4"),
        ("max()", "function 'max' expects at least 1 argument(s), got 0"),
        ("math.sqrt(1, 2)", "function 'math.sqrt' expects 1 argument(s), got 2"),
        ("[1].push(1, 2)", "method 'push' on list expects 1 argument(s), got 2; to add several values, write xs.extend([a, b])"),
        ("[1].append()", "method 'append' on list expects 1 argument(s), got 0"),
        ("[1].sort(len)", "method 'sort' on list expects 0 argument(s), got 1; to sort by a key, write xs.sort_by(f)"),
        ("\"a\".strip(\"x\", 1)", "method 'strip' on str expects 0 or 1 argument(s), got 2"),
        ("{\"a\": 1}.get()", "method 'get' on map expects 1 or 2 argument(s), got 0"),
        ("[1].map(fn(a, b) = a)", "'map' calls its function with 1 argument(s), but this one takes 2"),
        ("P(1).m()", "method 'm' on struct 'P' expects 1 or 2 argument(s), got 0"),
        ("P(1, 2)", "too many arguments for struct 'P': it has 1 field(s) but 2 were given"),
        ("two(1)", "function 'two' expects 2 argument(s), got 1"),
        // No type has a method that takes this many.
        ("two(1, 2).upper(1)", "method 'upper' on str expects 0 argument(s), got 1"),
    ] {
        let source = format!("import math\n{structs}fn two(a, b):\n    return a\nprint({call})\n");
        let error = compile(&source).expect_err(call);
        assert!(error.contains(want) && error.contains("(line 9)"), "{call}: {error}");
    }
}

#[test]
fn a_name_of_the_program_has_its_own_count() {
    for source in [
        "fn len(a, b):\n    return a\nprint(len(1, 2))\n",
        "fn f(max):\n    return max(1, 2, 3)\nprint(f(fn(a, b, c) = b))\n",
        "struct P:\n    upper: any\nfn f(p):\n    return p.upper(1)\nprint(f(P(fn(a) = a)))\n",
        "print()\nprint(1, 2, 3)\nprint(\"a b\".split(), min(1, 2, 3), round(2.55, 1))\n",
    ] {
        compile(source).unwrap_or_else(|e| panic!("{source}{e}"));
    }
}
