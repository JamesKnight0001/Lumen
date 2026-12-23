//! `fs.embed_text` and `fs.embed_bytes` pack files at compile time (LIB-05).
//! The fixture `tests/regressions/embed_files` covers the values on each engine.

use std::path::PathBuf;
use std::process::{Command, Output};

fn project(name: &str, files: &[(&str, &[u8])]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lumen_embed_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (file, content) in files {
        std::fs::write(dir.join(file), content).unwrap();
    }
    dir
}

fn lumen(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

#[test]
fn a_built_program_does_not_need_its_embedded_files() {
    // The assembly backend writes Windows programs only.
    let (backend, linker) = if cfg!(windows) { ("asm", "gcc") } else { ("llvm", "clang") };
    if Command::new(linker).arg("--version").output().is_err() {
        eprintln!("SKIP embed_files: {linker} not found");
        return;
    }
    let source = b"import fs\nprint(fs.embed_text(\"a.txt\"), fs.embed_bytes(\"b.bin\"))\n";
    let dir = project(
        "build",
        &[("app.lm", source), ("a.txt", b"one"), ("b.bin", &[0, 255, 13, 10])],
    );
    let exe = format!("app{}", std::env::consts::EXE_SUFFIX);
    let built = lumen(&dir, &["build", "--backend", backend, "app.lm", "-o", &exe]);
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    std::fs::remove_file(dir.join("a.txt")).unwrap();
    std::fs::remove_file(dir.join("b.bin")).unwrap();
    let run = Command::new(dir.join(&exe)).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "one [0, 255, 13, 10]"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn embed_errors_name_the_line_and_the_fix() {
    let cases = [
        (
            "missing",
            "fn f():\n    return fs.embed_text(\"nope.txt\")\nprint(f())",
            "line 3: fs.embed_text cannot read 'nope.txt'",
            "the folder of this source file",
        ),
        (
            "variable",
            "let p = \"b.bin\"\nprint(fs.embed_bytes(p))",
            "line 3: fs.embed_bytes reads its file while compiling",
            "use fs.read_text or fs.read_bytes",
        ),
        (
            "binary",
            "print(fs.embed_text(\"b.bin\"))",
            "line 2: the file is not UTF-8 text",
            "use fs.embed_bytes",
        ),
    ];
    for (name, body, message, fix) in cases {
        let source = format!("import fs\n{body}\n");
        let dir = project(name, &[("app.lm", source.as_bytes()), ("b.bin", &[0, 255])]);
        let out = lumen(&dir, &["run", "app.lm"]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name}");
        assert!(err.contains(message) && err.contains(fix), "{name}: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
