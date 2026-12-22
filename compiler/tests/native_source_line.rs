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
