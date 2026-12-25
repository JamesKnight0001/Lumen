//! A fault in a one-line function names that function and its line, whether
//! or not the optimizer runs (LANG-59). Compile errors mark the token they
//! are about, counted in characters (LANG-32).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const LUMEN: &str = env!("CARGO_BIN_EXE_lumen");

fn project(name: &str, helper: &str, main: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lumen_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("helper.lm"), helper).unwrap();
    std::fs::write(dir.join("main.lm"), main).unwrap();
    dir
}

fn lumen(dir: &Path, args: &[&str], optimize: bool) -> Output {
    let mut cmd = Command::new(LUMEN);
    cmd.args(args).current_dir(dir).env_remove("LUMEN_NO_OPT");
    if !optimize {
        cmd.env("LUMEN_NO_OPT", "1");
    }
    cmd.output().unwrap()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).replace("\r\n", "\n")
}

#[test]
fn a_fault_in_a_one_line_function_names_its_own_line() {
    let dir = project(
        "fault_lines",
        "fn share(total, n):\n    return total / n\n",
        "import helper\n\nfn main():\n    print(helper.share(10, 0))\n",
    );
    for optimize in [true, false] {
        for engine in ["--interp", "--vm"] {
            let err = stderr(&lumen(&dir, &["run", engine, "main.lm"], optimize));
            assert!(err.contains("--> helper.lm:2:5"), "{engine}, optimizer {optimize}: {err}");
            assert!(err.contains("share\n"), "{engine}, optimizer {optimize}: {err}");
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_unknown_name_in_a_one_line_function_names_its_own_line() {
    let dir = project(
        "unknown_name",
        "fn greeting():\n    return \"é😀\" + missing\n",
        "import helper\n\nfn main():\n    print(helper.greeting())\n",
    );
    for optimize in [true, false] {
        for args in [&["check", "main.lm"][..], &["build", "--backend", "llvm", "main.lm"][..]] {
            let out = lumen(&dir, args, optimize);
            let err = stderr(&out);
            assert!(!out.status.success());
            assert!(
                err.contains("undefined variable 'missing'") && err.contains("--> helper.lm:2"),
                "{args:?}, optimizer {optimize}: {err}"
            );
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The `line`, `column`, `end_column` and message that `lumen check` reports.
fn check(dir: &Path, source: &str) -> String {
    std::fs::write(dir.join("main.lm"), source).unwrap();
    let err = stderr(&lumen(dir, &["check", "main.lm", "--message-format", "json"], true));
    let part = |key: &str| {
        let (_, rest) = err.split_once(&format!("\"{key}\":")).unwrap_or_else(|| panic!("no {key}: {err}"));
        rest.split([',', '}']).next().unwrap().to_string()
    };
    let (_, message) = err.split_once("\"message\":\"").unwrap();
    let message = message.split("\",\"file").next().unwrap();
    format!("{}:{}-{} {message}", part("line"), part("column"), part("end_column"))
}

#[test]
fn compile_errors_mark_their_token() {
    let dir = project("spans", "", "");
    for (source, want) in [
        ("print(\"é😀\" + ))\n", "1:14-15 line 1: expected an expression, found `)`; a value is missing before this `)`"),
        ("fn main():\n\tlet s = \"😀\" + (1 22)\n", "2:19-21 line 2: expected `)`, found `22`; an operator or a `,` is missing before it"),
        ("if x\n    print(1)\n", "1:5-6 line 1: expected `:`, found the end of the line"),
        ("let xs = [1, 2  # open\n", "1:10-11 line 1: this `[` is never closed; add the missing `]`"),
        (
            "fn main():\n    fn inner[T](a: T):\n        print(a)\n",
            "2:8-13 line 2: `inner` is inside another function and cannot have type parameters; move it out",
        ),
        (
            "print(max(1, b=3))\n",
            "1:14-15 line 1: `max` has no parameter `b`; it has `key`, `default`",
        ),
        ("struct P:\n    x\n", "2:6-7 line 2: field `x` needs a type, for example `x: int`"),
        ("let let = 1\n", "1:5-8 line 1: `let` is a keyword and cannot be used as a name"),
        ("let x = 1 \"a b\"\n", "1:11-16 line 1: expected the end of the line, found a string; an operator or a `,` is missing before it, or it belongs on a new line"),
        ("fn main():\n    let gone: int = \"é\"\n", "2:9-13 'gone' in main: expected 'int', found 'str'"),
        (
            "fn main():\n    let m = {\"k\": 1}\n    print(\"😀 gone\", m.gone, gone)\n",
            "3:29-33 undefined variable 'gone' - is it spelled correctly and in scope?",
        ),
    ] {
        assert_eq!(check(&dir, source), want, "{source}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Errors found while an engine generates its code, in an imported file.
#[test]
fn errors_from_code_generation_name_their_line() {
    for (call, want) in [
        ("share(total: 1, n: 2)", "'share' is a function, so its arguments are named with `=`, as in `share(name=value)`"),
        ("Missing(a: 1)", "no struct named 'Missing'"),
        ("[1].map(fn(x) = Missing(a: x))", "no struct named 'Missing'"),
    ] {
        let helper = format!("fn share(total, n):\n    return total / n\n\nfn use():\n    let one = 1\n    return {call}\n");
        let dir = project("generated", &helper, "import helper\n\nfn main():\n    print(helper.use())\n");
        for args in [
            &["run", "--interp", "main.lm"][..],
            &["run", "--vm", "main.lm"],
            &["build", "--backend", "llvm", "main.lm"],
            &["build", "--backend", "asm", "main.lm"],
        ] {
            if args.contains(&"asm") && !cfg!(windows) {
                continue;
            }
            let out = lumen(&dir, args, true);
            let err = stderr(&out);
            assert!(!out.status.success(), "{args:?}");
            assert!(err.contains(want) && err.contains("--> helper.lm:6:"), "{args:?}: {err}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// It used to build, and then fault on a null pointer.
#[test]
fn raw_memory_in_a_managed_function_is_a_compile_error() {
    for ty in ["P", "[u8; 4]"] {
        let main = format!("repr(C) struct P:\n    x: i32\n\nfn main():\n    let p: {ty} = zeroed()\n    print(p)\n");
        let dir = project("managed_zeroed", "", &main);
        let out = lumen(&dir, &["build", "--backend", "llvm", "main.lm"], true);
        let err = stderr(&out);
        assert!(!out.status.success());
        assert!(err.contains("'p' cannot be zeroed()") && err.contains("--> main.lm:5:"), "{ty}: {err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// A program, the line of its fault, and a part of the message.
const FAULTS_IN_THE_LIBRARY: &[(&str, &str, &str)] = &[
    ("fn cut(xs, n):\n    let a = 1\n    return xs[0:2:n]\n\nprint(cut([1], 0))\n", "3:5", "the step of a slice cannot be 0"),
    ("let empty = []\nprint(1)\nprint(max(empty, key=fn(x) = x))\n", "3:1", "give it a `default`"),
    ("let xs = [1]\nlet a, *b, c = xs\nprint(a)\n", "2:1", "at least 2 values"),
    ("print(1, sep=\"\")\nprint(1, sep=3)\n", "2:1", "must be strings"),
    ("import csv\n\nfn load():\n    return csv.parse(5)\n\nload()\n", "4:5", "expected a string"),
    ("import toml\nlet text = \"a = \"\nprint(toml.parse(text))\n", "3:1", "toml.parse"),
    // The key function runs lines of its own before the error.
    ("let xs = [1, \"a\"]\nprint(sorted(xs, key=fn(x):\n    let y = x\n    return y\n))\n", "2:1", "no order"),
    // The program's own function keeps its line, and a caught error leaves none behind.
    ("print(sorted([1, 2], key=fn(x):\n    let y = 0\n    return x / y\n))\n", "3:5", "zero"),
    ("try: print([1][::0])\ncatch e: print(e)\nlet n = 0\nprint(1 / n)\n", "4:1", "zero"),
];

#[test]
fn a_fault_in_the_library_names_the_line_that_called_it() {
    for (i, (source, place, message)) in FAULTS_IN_THE_LIBRARY.iter().enumerate() {
        let dir = project(&format!("library_fault{i}"), "", source);
        for optimize in [true, false] {
            for engine in ["--interp", "--vm", "llvm", "asm"] {
                // The ASM backend builds Windows programs only.
                if engine == "asm" && !cfg!(windows) {
                    continue;
                }
                let out = if engine.starts_with("--") {
                    lumen(&dir, &["run", engine, "main.lm"], optimize)
                } else {
                    let exe = dir.join(format!("{engine}{optimize}.exe"));
                    let built = lumen(&dir, &["build", "--backend", engine, "main.lm", "-o", exe.to_str().unwrap()], optimize);
                    assert!(built.status.success(), "{}", stderr(&built));
                    Command::new(exe).current_dir(&dir).output().unwrap()
                };
                let err = stderr(&out);
                assert!(
                    err.contains(&format!("--> main.lm:{place}\n")) && err.contains(message),
                    "{engine}, optimizer {optimize}, {source}: {err}"
                );
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
