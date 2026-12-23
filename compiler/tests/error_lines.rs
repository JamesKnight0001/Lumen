//! An error names the line of the statement that failed, also if that
//! statement called a function first: the function stores lines of its own.

use std::path::Path;
use std::process::{Command, Output};

const PROGRAM: &str = include_str!("error_lines.lm");

/// The line marked "# here" of every case, in the order of the list `cases`.
fn expected_lines() -> Vec<usize> {
    let lines = PROGRAM.lines().enumerate();
    lines.filter(|(_, l)| l.ends_with("# here")).map(|(i, _)| i + 1).collect()
}

fn output(command: &mut Command, dir: &Path) -> Output {
    command.current_dir(dir).output().unwrap()
}

fn wrong_lines(engine: &str, command: &[String], dir: &Path) -> Vec<String> {
    let mut wrong = Vec::new();
    for (case, line) in expected_lines().iter().enumerate() {
        let mut run = Command::new(&command[0]);
        run.args(&command[1..]).arg(case.to_string()).env("LUMEN_RUN_NATIVE", "0");
        let ran = output(&mut run, dir);
        let error = String::from_utf8_lossy(&ran.stderr);
        if ran.status.success() || !error.contains(&format!("p.lm:{line}:")) {
            wrong.push(format!("{engine}, case {case}, line {line}: {error}"));
        }
    }
    wrong
}

#[test]
fn an_error_after_a_call_names_the_line_of_its_own_statement() {
    let dir = std::env::temp_dir().join(format!("lumen_error_lines_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("p.lm"), PROGRAM).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");

    let mut engines: Vec<(String, Vec<String>)> = Vec::new();
    for flag in ["--vm", "--interp"] {
        engines.push((flag.into(), vec![lumen.into(), "run".into(), flag.into(), "p.lm".into()]));
    }
    for backend in ["llvm", "asm"] {
        for optimize in [true, false] {
            let name = format!("{backend}{}.exe", if optimize { "" } else { "_plain" });
            let mut build = Command::new(lumen);
            build.args(["build", "--backend", backend, "p.lm", "-o", &name]);
            if !optimize {
                build.env("LUMEN_NO_OPT", "1");
            }
            let built = output(&mut build, &dir);
            assert!(built.status.success(), "{name}: {}", String::from_utf8_lossy(&built.stderr));
            let exe = dir.join(&name).display().to_string();
            engines.push((name, vec![exe]));
        }
    }

    let wrong: Vec<String> = std::thread::scope(|threads| {
        let running: Vec<_> = engines.iter().map(|e| threads.spawn(|| wrong_lines(&e.0, &e.1, &dir))).collect();
        running.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let _ = std::fs::remove_dir_all(&dir);
}
