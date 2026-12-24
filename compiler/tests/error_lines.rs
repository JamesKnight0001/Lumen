//! An error names the line of the statement that failed, also if that
//! statement called a function first: the function stores lines of its own.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PROGRAM: &str = include_str!("error_lines.lm");
const LUMEN: &str = env!("CARGO_BIN_EXE_lumen");

/// Four threads run at once, and one of them fails.
const THREADS: &str = "\
import thread

fn busy(k):
    let n = 0
    while true:
        n += k[n % 3]
        n -= 1

fn fails(k):
    for i in 0..3000000:
        k[i % 3] = i
    return k[3]  # here

let others = [thread.spawn(busy, [1, 2, 3]) for _ in 0..3]
thread.join(thread.spawn(fails, [1, 2, 3]))
";

/// The line marked "# here" of every case, in the order of the list `cases`.
fn expected_lines(program: &str) -> Vec<usize> {
    let lines = program.lines().enumerate();
    lines.filter(|(_, l)| l.ends_with("# here")).map(|(i, _)| i + 1).collect()
}

fn output(command: &mut Command, dir: &Path) -> Output {
    command.current_dir(dir).output().unwrap()
}

fn wrong_lines(program: &str, engine: &str, command: &[String], dir: &Path) -> Vec<String> {
    let mut wrong = Vec::new();
    for (case, line) in expected_lines(program).iter().enumerate() {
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

fn new_dir(name: &str, program: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lumen_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("p.lm"), program).unwrap();
    dir
}

/// Native programs of the backends of this system, with the optimizer on and off.
fn native_programs(dir: &Path) -> Vec<(String, Vec<String>)> {
    let mut programs = Vec::new();
    for &backend in if cfg!(windows) { &["llvm", "asm"][..] } else { &["llvm"] } {
        for optimize in [true, false] {
            let name = format!("{backend}{}.exe", if optimize { "" } else { "_plain" });
            let mut build = Command::new(LUMEN);
            build.args(["build", "--backend", backend, "p.lm", "-o", &name]);
            if !optimize {
                build.env("LUMEN_NO_OPT", "1");
            }
            let built = output(&mut build, dir);
            assert!(built.status.success(), "{name}: {}", String::from_utf8_lossy(&built.stderr));
            let exe = dir.join(&name).display().to_string();
            programs.push((name, vec![exe]));
        }
    }
    programs
}

#[test]
fn an_error_after_a_call_names_the_line_of_its_own_statement() {
    let dir = new_dir("error_lines", PROGRAM);
    let mut engines: Vec<(String, Vec<String>)> = Vec::new();
    for flag in ["--vm", "--interp"] {
        engines.push((flag.into(), vec![LUMEN.into(), "run".into(), flag.into(), "p.lm".into()]));
    }
    engines.extend(native_programs(&dir));

    let wrong: Vec<String> = std::thread::scope(|threads| {
        let running: Vec<_> =
            engines.iter().map(|e| threads.spawn(|| wrong_lines(PROGRAM, &e.0, &e.1, &dir))).collect();
        running.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_error_in_a_thread_names_its_own_line() {
    let dir = new_dir("thread_error_lines", THREADS);
    let mut wrong = Vec::new();
    for (name, command) in native_programs(&dir) {
        for _ in 0..5 {
            wrong.extend(wrong_lines(THREADS, &name, &command, &dir));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let _ = std::fs::remove_dir_all(&dir);
}
