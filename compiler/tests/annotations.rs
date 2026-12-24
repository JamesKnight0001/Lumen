//! Values that do not fit their type annotation, found when compiling.
use std::path::Path;

fn compile(source: &str) -> Result<(), String> {
    lumenc::compile(source, Path::new("."), true).map(|_| ()).map_err(|e| e.to_string())
}

#[test]
fn a_wrong_item_is_named_with_its_place() {
    for (source, want) in [
        ("let y: list[int] = [1, \"a\"]\n", "'y': expected 'list[int]', found 'str' at [1]"),
        ("let y: list[list[int]] = [[1], [2, nil]]\n", "'y': expected 'list[list[int]]', found 'nil' at [1][1]"),
        ("let m: map[str, int] = {\"a\": 1, \"b\": 1.5}\n", "'m': expected 'map[str, int]', found 'f64' at [\"b\"]"),
        ("let m: map[str, int] = {1: 1}\n", "'m': expected 'map[str, int]', found 'i64' as a key"),
        ("let p: (int, str) = (1, 2)\n", "'p': expected '(int, str)', found 'i64' at [1]"),
        ("let p: (int, str) = (1, \"a\", 2)\n", "'p': expected '(int, str)', found 3 values"),
        ("let y: list[int] = {}\n", "'y': expected 'list[int]', found 'map'"),
        ("fn f(xs: list[int]) = xs\nprint(f([\"a\"]))\n", "call to 'f': expected 'list[int]', found 'str' at [0]"),
    ] {
        let error = compile(source).expect_err(source);
        assert!(error.contains(want) && error.contains("(line "), "{source}{error}");
    }
}

#[test]
fn a_method_checks_its_arguments_when_the_struct_is_known() {
    let shop = "struct Shop:\n    n: int\nimpl Shop:\n    fn add(self, k: int) -> Self:\n        return self\n";
    let error = compile(&format!("{shop}Shop(1).add(2).add(\"x\")\n")).expect_err("a str");
    assert!(error.contains("call to 'Shop.add': expected 'int', found 'str' (line 6)"), "{error}");
}

#[test]
fn a_variable_has_the_type_of_its_last_value() {
    let takes_str = "fn f(s: str) = s\n";
    for body in [
        "let x = 1\nx = \"a\"\nprint(f(x))\n",
        "let x = 1\nif len(\"a\") == 1:\n    x = \"a\"\nprint(f(x))\n",
        "let x = 1\nfor i in 0..2:\n    if i == 1:\n        print(f(x))\n    x = \"a\"\n",
        "let x = 1\nlet set = fn():\n    x = \"a\"\nset()\nprint(f(x))\n",
        "let x = 1\ntry:\n    x = \"a\"\n    raise \"e\"\ncatch e:\n    print(f(x))\n",
    ] {
        assert_eq!(compile(&format!("{takes_str}{body}")), Ok(()), "{body}");
    }
    let error = compile(&format!("{takes_str}let x = \"a\"\nx = 1\nprint(f(x))\n")).expect_err("an int");
    assert!(error.contains("expected 'str', found 'i64' (line 4)"), "{error}");
}
