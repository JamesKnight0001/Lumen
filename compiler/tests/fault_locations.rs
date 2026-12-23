//! A fault in a one-line function names that function and its line, whether
//! or not the optimizer runs (LANG-59).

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
