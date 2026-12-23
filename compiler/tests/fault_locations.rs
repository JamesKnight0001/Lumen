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
        ("print(\"é😀\" + ))\n", "1:14-15 line 1: expected an expression, found `)`"),
        ("fn main():\n\tlet s = \"😀\" + (1 22)\n", "2:19-21 line 2: expected `)`, found `22`"),
        ("if x\n    print(1)\n", "1:5-6 line 1: expected `:`, found the end of the line"),
        ("let xs = [1, 2  # open\n", "1:15-16 line 1: expected `]`, found the end of the file"),
        ("let let = 1\n", "1:5-8 line 1: `let` is a keyword and cannot be used as a name"),
        ("let x = 1 \"a b\"\n", "1:11-16 line 1: expected the end of the line, found a string"),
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
