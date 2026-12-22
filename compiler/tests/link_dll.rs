//! `extern "C" from "x.dll"` links on Windows without an import library.
#![cfg(windows)]

use std::process::Command;

fn lumen(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_lumen")).args(args).current_dir(dir).output().unwrap()
}

#[test]
fn a_dll_next_to_the_source_links_without_an_import_library() {
    if Command::new("gcc").arg("--version").output().is_err() {
        eprintln!("SKIP link_dll: gcc not found");
        return;
    }
    let dir = std::env::temp_dir().join(format!("lumen_link_dll_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("third_party.c"),
        "__declspec(dllexport) int triple(int x) { return x * 3; }\n",
    )
    .unwrap();
    let cc = Command::new("gcc")
        .args(["-shared", "third_party.c", "-o", "third_party.dll"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(cc.status.success(), "gcc failed: {}", String::from_utf8_lossy(&cc.stderr));
    std::fs::write(
        dir.join("app.lm"),
        "extern \"C\" from \"third_party.dll\":\n    fn triple(x: i32) -> i32\n\nprint(triple(14))\n",
    )
    .unwrap();
    for backend in ["asm", "llvm"] {
        if backend == "llvm" && (lumenc::llvm::find_clang().is_none() || lumenc::llvm::find_lld().is_none()) {
            eprintln!("SKIP link_dll on llvm: clang and lld are needed");
            continue;
        }
        let exe = format!("app_{backend}.exe");
        let built = lumen(&dir, &["build", "--backend", backend, "app.lm", "-o", &exe]);
        assert!(built.status.success(), "{backend}: {}", String::from_utf8_lossy(&built.stderr));
        let run = Command::new(dir.join(&exe)).current_dir(&dir).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "42", "{backend}");
    }

    // A library that exists nowhere still names itself in the error.
    std::fs::write(
        dir.join("missing.lm"),
        "extern \"C\" from \"not_here.dll\":\n    fn f(x: i32) -> i32\n\nprint(f(1))\n",
    )
    .unwrap();
    let built = lumen(&dir, &["build", "--backend", "asm", "missing.lm", "-o", "missing.exe"]);
    assert!(!built.status.success());
    assert!(String::from_utf8_lossy(&built.stderr).contains("not_here"));
    let _ = std::fs::remove_dir_all(&dir);
}
