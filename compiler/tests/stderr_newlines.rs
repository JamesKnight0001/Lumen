//! A program writes the same bytes to stderr however it runs: a built one does
//! not turn `\n` into `\r\n` on Windows, as it does not on stdout. A value that
//! is not a string is written as `print` shows it.

use std::path::PathBuf;
use std::process::Command;

const PROGRAM: &str = "\
import io

io.eprintln(\"one\")
io.eprint(\"two\\n\")
io.eprint(3)
";

#[test]
fn built_programs_write_line_feeds_to_stderr() {
    let dir: PathBuf = std::env::temp_dir().join(format!("lumen-stderr-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.lm");
    std::fs::write(&source, PROGRAM).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");

    let ran = Command::new(lumen).arg("run").arg(&source).output().unwrap();
    assert_eq!(ran.stderr, b"one\ntwo\n3", "lumen run");

    for &backend in if cfg!(windows) { &["llvm", "asm"][..] } else { &["llvm"] } {
        let exe = dir.join(format!("{backend}{}", std::env::consts::EXE_SUFFIX));
        let built = Command::new(lumen)
            .args(["build", "--backend", backend])
            .arg(&source)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        let ran = Command::new(&exe).output().unwrap();
        assert_eq!(ran.stderr, b"one\ntwo\n3", "{backend}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
