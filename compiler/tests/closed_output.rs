//! A program whose output nobody reads any more ends without a message, as in
//! `lumen run big.lm | head -1`.

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};

const NO_READER: i32 = 141;

/// Lines without end on one of the outputs.
const PRINTS: &str = "while true: print(\"line\")\n";
const ERRORS: &str = "import io\nwhile true: io.eprintln(\"line\")\n";

fn start(mut command: Command, dir: &Path) -> Child {
    command.current_dir(dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
}

/// Reads one line of the output, closes it, and returns the exit code and what
/// the program wrote to the other output.
fn read_one_line(mut child: Child, of_errors: bool) -> (i32, String) {
    fn first(stream: impl Read) {
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        assert_eq!(line.trim_end(), "line");
    }
    let mut rest = String::new();
    if of_errors {
        first(child.stderr.take().unwrap());
        child.stdout.take().unwrap().read_to_string(&mut rest).unwrap();
    } else {
        first(child.stdout.take().unwrap());
        child.stderr.take().unwrap().read_to_string(&mut rest).unwrap();
    }
    let status = child.wait().unwrap();
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(&status).map(|n| 128 + n);
    #[cfg(not(unix))]
    let signal = None;
    (status.code().or(signal).unwrap(), rest)
}

#[test]
fn a_program_ends_quietly_when_nobody_reads_its_output() {
    let dir = std::env::temp_dir().join(format!("lumen_closed_output_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lumen = || Command::new(env!("CARGO_BIN_EXE_lumen"));
    for (source, of_errors) in [(PRINTS, false), (ERRORS, true)] {
        std::fs::write(dir.join("main.lm"), source).unwrap();
        for engine in ["--interp", "--vm"] {
            let mut run = lumen();
            run.args(["run", engine, "main.lm"]).env("LUMEN_RUN_NATIVE", "0");
            assert_eq!(read_one_line(start(run, &dir), of_errors), (NO_READER, String::new()), "{engine}: {source}");
        }
        let backends: &[&str] = if cfg!(all(windows, target_arch = "x86_64")) { &["llvm", "asm"] } else { &["llvm"] };
        for backend in backends {
            let exe = dir.join(format!("{backend}{of_errors}{}", std::env::consts::EXE_SUFFIX));
            let built = lumen()
                .args(["build", "--backend", backend, "main.lm", "-o"])
                .arg(&exe)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
            let ended = read_one_line(start(Command::new(&exe), &dir), of_errors);
            assert_eq!(ended, (NO_READER, String::new()), "{backend}: {source}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The compiler's own output, which is larger than a pipe holds.
#[test]
fn lumen_check_ends_quietly_when_nobody_reads_its_output() {
    let dir = std::env::temp_dir().join(format!("lumen_closed_check_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("one.lm"), "print(1)\n").unwrap();
    let mut check = Command::new(env!("CARGO_BIN_EXE_lumen"));
    check.arg("check").args(std::iter::repeat("one.lm").take(3000));
    let mut child = start(check, &dir);
    drop(child.stdout.take());
    let mut errors = String::new();
    child.stderr.take().unwrap().read_to_string(&mut errors).unwrap();
    assert_eq!((child.wait().unwrap().code(), errors.as_str()), (Some(NO_READER), ""));
    let _ = std::fs::remove_dir_all(&dir);
}
