//! A native program stopped by an uncaught error shows the source line and
//! caret `lumen run` shows, as long as the source file still holds the text
//! it was built from (LANG-25, decision 0015).
use std::path::{Path, PathBuf};
use std::process::Command;

const BACKENDS: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
const LUMEN: &str = env!("CARGO_BIN_EXE_lumen");

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lumen_srcline_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn build(cwd: &Path, file: &str, backend: &str, exe: &Path) {
    let b = Command::new(LUMEN)
        .args(["build", file, "--backend", backend, "-o"])
        .arg(exe)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(b.status.success(), "{backend} build failed: {}", String::from_utf8_lossy(&b.stderr));
}

/// Stderr up to the stack trace of a run that must stop with status 1.
fn report(cmd: &mut Command) -> String {
    let r = cmd.output().unwrap();
    let err = String::from_utf8_lossy(&r.stderr).replace("\r\n", "\n");
    assert_eq!(r.status.code(), Some(1), "{err}");
    err.split("stack trace:\n").next().unwrap().to_string()
}

fn interp_report(cwd: &Path, file: &str) -> String {
    report(Command::new(LUMEN).args(["run", "--interp", file]).env("LUMEN_RUN_NATIVE", "0").current_dir(cwd))
}

fn without_source(report: &str) -> String {
    report.lines().filter(|l| !l.contains(" | ")).map(|l| format!("{l}\n")).collect()
}

#[test]
fn native_errors_show_the_source_line_only_while_the_file_matches_the_build() {
    const FILE: &str = "größe_日本.lm";
    const SRC: &str = "# Größe\nfn main():\n    let xs = [1, 2]\n    print(\"é\", xs[9])\n";
    for backend in BACKENDS {
        let tmp = TempDir::new(&format!("match_{backend}"));
        let (dir, src) = (&tmp.0, tmp.0.join(FILE));
        std::fs::write(&src, SRC).unwrap();
        let exe = dir.join("p.exe");
        build(dir, FILE, backend, &exe);
        let native = || report(Command::new(&exe).current_dir(dir));

        let full = interp_report(dir, FILE);
        assert!(full.contains("     4 |     print(\"é\", xs[9])\n       |     ^\n"), "{full}");
        assert_eq!(native(), full, "{backend}");
        std::fs::write(&src, SRC.replace('\n', "\r\n")).unwrap();
        assert_eq!(native(), full, "{backend}: CRLF checkout");

        let bare = without_source(&full);
        std::fs::write(&src, SRC.replace("[1, 2]", "[1, 3]")).unwrap();
        assert_eq!(native(), bare, "{backend}: edited on another line");
        std::fs::write(&src, SRC.trim_end()).unwrap();
        assert_eq!(native(), bare, "{backend}: truncated");
        std::fs::File::create(&src).unwrap().set_len(64 << 20).unwrap();
        assert_eq!(native(), bare, "{backend}: huge");
        std::fs::remove_file(&src).unwrap();
        assert_eq!(native(), bare, "{backend}: missing");
        std::fs::create_dir(&src).unwrap();
        assert_eq!(native(), bare, "{backend}: directory");
    }
}

#[test]
fn long_and_deeply_indented_source_lines_are_shown_whole() {
    let tmp = TempDir::new("long");
    let indent = " ".repeat(300); // past the one-byte column table
    let line = format!("{indent}let y = xs[9]  # {}", "x".repeat(70_000));
    std::fs::write(tmp.0.join("p.lm"), format!("fn main():\n    let xs = [1]\n    if true:\n{line}\n{indent}print(y)\n")).unwrap();
    let exe = tmp.0.join("p.exe");
    build(&tmp.0, "p.lm", "llvm", &exe);
    // Without its column, the location line ends after the line number.
    let want = interp_report(&tmp.0, "p.lm").replace("p.lm:4:301\n", "p.lm:4\n");
    assert!(want.contains(&format!("       | {indent}^\n")));
    assert!(report(Command::new(&exe).current_dir(&tmp.0)) == want);
}

#[test]
fn a_memory_fault_shows_the_source_line() {
    // The fault handler prints this report, not the ordinary error path.
    for backend in BACKENDS {
        let tmp = TempDir::new(&format!("fault_{backend}"));
        std::fs::write(
            tmp.0.join("p.lm"),
            "import mem\nfn main():\n    let p: *i64 = mem.alloc(16)\n    p[100000000000] = 1\n",
        )
        .unwrap();
        let exe = tmp.0.join("p.exe");
        build(&tmp.0, "p.lm", backend, &exe);
        let err = report(Command::new(&exe).current_dir(&tmp.0));
        assert!(
            err.contains("  --> p.lm:4:5\n     4 |     p[100000000000] = 1\n       |     ^\n  = help: "),
            "{backend}: {err}"
        );
    }
}

#[test]
fn executables_do_not_hold_the_absolute_path_of_a_source() {
    // Built from another directory, an executable stored every source's full
    // path, user name included (LANG-43).
    for backend in BACKENDS {
        let tmp = TempDir::new(&format!("private_{backend}"));
        let project = tmp.0.join("app");
        let elsewhere = tmp.0.join("elsewhere");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let main = project.join("src/main.lm");
        std::fs::write(
            &main,
            "import csv\nimport .helper\n\nfn main():\n    print(csv.parse(\"a,b\"))\n    print(helper.pick([1], 7))\n",
        )
        .unwrap();
        std::fs::write(project.join("src/helper.lm"), "fn pick(xs, i):\n    return xs[i]\n").unwrap();
        let exe = tmp.0.join("p.exe");
        build(&elsewhere, main.to_str().unwrap(), backend, &exe);

        // The temporary directory's own name stands for the whole path: it is
        // in every spelling of it, whatever the separators.
        let name = tmp.0.file_name().unwrap().to_str().unwrap();
        let bytes = std::fs::read(&exe).unwrap();
        let wide: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        for needle in [name.as_bytes(), &wide] {
            assert!(!bytes.windows(needle.len()).any(|w| w == needle), "{backend}: the executable holds {name}");
        }

        // The short path still finds the source from the folder above it.
        let head = "runtime error[E0006]: index out of range: 7, but the list has 1 item\n  --> src/helper.lm:2:5\n";
        let source = "     2 |     return xs[i]\n       |     ^\n";
        let away = report(Command::new(&exe).current_dir(&elsewhere));
        assert!(away.starts_with(&format!("{head}  = help: ")), "{backend}: {away}");
        let near = report(Command::new(&exe).current_dir(&project));
        assert!(near.starts_with(&format!("{head}{source}  = help: ")), "{backend}: {near}");
    }
}

#[test]
fn a_native_lumen_run_names_a_source_outside_the_working_directory_in_full() {
    // `lumen run` builds a program that starts threads. That build is
    // temporary, so its errors read as on the other engines.
    let tmp = TempDir::new("run");
    let elsewhere = tmp.0.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let main = tmp.0.join("main.lm");
    let body = "fn work(n):\n    return n\n\nfn main():\n    let t = thread.spawn(work, 1)\n    let xs = [1]\n    print(xs[4])\n";
    std::fs::write(&main, format!("import thread\n{body}")).unwrap();
    let err = report(Command::new(LUMEN).arg("run").arg(&main).current_dir(&elsewhere));
    let path = std::fs::canonicalize(&main).unwrap().to_string_lossy().replace(r"\\?\", "").replace('\\', "/");
    assert!(err.contains(&format!("  --> {path}:8:5\n     8 |     print(xs[4])\n       |     ^\n")), "{err}");
}
