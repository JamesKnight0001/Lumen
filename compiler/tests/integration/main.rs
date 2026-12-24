//! Integration tests for the `lumenc` library: exercise the public API
//! (`parse_program`, `compile`) and the interpreter end to end, asserting on
//! captured output. These run with `cargo test` and complement the language-level
//! differential suite in `tests/run_tests.py` (which also checks the native
//! backend for byte-identical output).

use lumenc::interp::{Interp, Value};
use lumenc::{compile, parse_program};
use std::path::{Path, PathBuf};

mod backends;
mod command_line;
mod foreign;
mod language;
mod nogc;
mod stdlib;
mod tasks;
mod types;

/// A temporary folder of this checkout's own, so that `cargo test` runs in two
/// checkouts at once do not delete each other's files.
fn temp_dir() -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut checkout = std::collections::hash_map::DefaultHasher::new();
    env!("CARGO_MANIFEST_DIR").hash(&mut checkout);
    let dir = std::env::temp_dir().join(format!("lumen-tests-{:08x}", checkout.finish() as u32));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Run a self-contained program through the interpreter and return whether it
/// completed without error. (Output goes to stdout; we assert on control flow
/// and on `Interp` state rather than capturing stdout here.)
fn run_ok(src: &str) -> bool {
    let prog = compile(src, Path::new("."), true).expect("compile");
    Interp::new().run(&prog).is_ok()
}

fn run_lumen_all_backends(tag: &str, src: &str) -> String {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join(format!("lumen_wavec_{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("prog.lm");
    std::fs::write(&src_path, src).unwrap();

    let run_out = std::process::Command::new(lumen)
        .args(["run", &src_path.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "interp failed: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let interp_s = String::from_utf8_lossy(&run_out.stdout)
        .replace("\r\n", "\n")
        .trim()
        .to_string();

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("prog_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &src_path.to_string_lossy(),
                "-o",
                &exe_path.to_string_lossy(),
                "--backend",
                backend,
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed: {}\n{}",
            String::from_utf8_lossy(&bld.stdout),
            String::from_utf8_lossy(&bld.stderr)
        );
        let exe_out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            exe_out.status.success(),
            "{backend} exec failed: {}",
            String::from_utf8_lossy(&exe_out.stderr)
        );
        let native_s = String::from_utf8_lossy(&exe_out.stdout)
            .replace("\r\n", "\n")
            .trim()
            .to_string();
        assert_eq!(
            interp_s, native_s,
            "backend mismatch ({backend}) on {tag}:\ninterp:\n{interp_s}\n{backend}:\n{native_s}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
    interp_s
}

fn run_all_backends(dir: &Path, lm_file: &Path, stem: &str, check_asm: bool) -> String {
    // Each hosted run names its engine and pins routing: plain `lumen run` is
    // the VM, which may fall back or route to native code (TEST-08).
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let mut expected: Option<String> = None;
    for no_opt in [false, true] {
        for engine in ["--interp", "--vm"] {
            let mut cmd = std::process::Command::new(lumen);
            cmd.args(["run", engine, &lm_file.to_string_lossy()])
                .env("LUMEN_RUN_NATIVE", "0")
                .env_remove("LUMEN_NO_OPT");
            if engine == "--vm" {
                cmd.env("LUMEN_VM_STRICT", "1");
            } else {
                cmd.env_remove("LUMEN_VM_STRICT");
            }
            if no_opt {
                cmd.env("LUMEN_NO_OPT", "1");
            }
            let out = cmd.output().unwrap();
            let label = format!("{engine}{}", if no_opt { " LUMEN_NO_OPT=1" } else { "" });
            assert!(
                out.status.success(),
                "{label} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let text = String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n");
            match &expected {
                None => expected = Some(text),
                Some(want) => assert_eq!(&text, want, "{label} differs from --interp"),
            }
        }
    }
    let expected = expected.unwrap();

    let exe_dir = &dir;
    let _ = exe_dir;
    let check_asm = check_asm && cfg!(windows);
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    for opt in ["-O0", "-O3"] {
        let llvm_exe = dir.join(format!("{stem}_llvm_{}{suffix}", &opt[2..]));
        let build_llvm = std::process::Command::new(lumen)
            .env("LUMEN_LLVM_OPT", opt)
            .args([
                "build",
                &lm_file.to_string_lossy(),
                "--backend",
                "llvm",
                "-o",
                &llvm_exe.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            build_llvm.status.success(),
            "llvm build failed: {}",
            String::from_utf8_lossy(&build_llvm.stderr)
        );
        let run_llvm = std::process::Command::new(&llvm_exe).output().unwrap();
        assert!(run_llvm.status.success(), "llvm exe failed");
        assert_eq!(
            String::from_utf8(run_llvm.stdout)
                .unwrap()
                .replace("\r\n", "\n"),
            expected,
            "llvm mismatch"
        );
    }

    if check_asm {
        let asm_exe = dir.join(format!("{stem}_asm.exe"));
        let build_asm = std::process::Command::new(lumen)
            .args([
                "build",
                &lm_file.to_string_lossy(),
                "--backend",
                "asm",
                "-o",
                &asm_exe.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            build_asm.status.success(),
            "asm build failed: {}",
            String::from_utf8_lossy(&build_asm.stderr)
        );
        let run_asm = std::process::Command::new(&asm_exe).output().unwrap();
        assert!(run_asm.status.success(), "asm exe failed");
        assert_eq!(
            String::from_utf8(run_asm.stdout)
                .unwrap()
                .replace("\r\n", "\n"),
            expected,
            "asm mismatch"
        );
    }

    expected
}

const NATIVE_BACKENDS: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };

/// Builds `src` with each of `backends`, runs it, and checks that output
/// printed before a memory fault survives, that stderr names the error and
/// its line, and that the exit status is 1.
fn assert_native_fault_reported(backends: &[&str], tag: &str, src: &str, want_err: &str, want_line: &str) {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    for backend in backends {
        let dir = temp_dir().join(format!("lumen_fault_{tag}_{backend}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lm = dir.join("fault.lm");
        let exe = dir.join("fault.exe");
        std::fs::write(&lm, src).unwrap();
        let b = std::process::Command::new(lumen)
            .args(["build", &lm.to_string_lossy(), "--backend", backend, "-o", &exe.to_string_lossy()])
            .output()
            .unwrap();
        assert!(b.status.success(), "{tag} {backend} build failed: {}", String::from_utf8_lossy(&b.stderr));
        let r = std::process::Command::new(&exe).env("LUMEN_NO_STACKTRACE", "1").output().unwrap();
        let out = String::from_utf8_lossy(&r.stdout);
        let err = String::from_utf8_lossy(&r.stderr).replace("\r\n", "\n");
        assert_eq!(out.trim(), "before", "{tag} {backend}: stdout lost; stderr: {err}");
        assert!(err.contains(want_err), "{tag} {backend}: stderr: {err}");
        assert!(err.contains(want_line), "{tag} {backend}: no line in stderr: {err}");
        assert_eq!(r.status.code(), Some(1), "{tag} {backend}: status {:?}, stderr: {err}", r.status);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn run_lumen_vm(tag: &str, src: &str) -> String {
    let dir = temp_dir().join(format!("lumen_wg_vm_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("prog.lm");
    std::fs::write(&p, src).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(["run", "--vm", &p.to_string_lossy()])
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "vm failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .replace("\r\n", "\n")
        .trim()
        .to_string()
}

/// Write `files` under a fresh directory, run `lumen <args> <entry>` there
/// with JSON diagnostics, and return the first diagnostic line.
fn diagnostic_json(case: &str, files: &[(&str, &str)], args: &[&str], entry: &str) -> String {
    let dir = temp_dir().join(format!("lumen-diag-{case}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, src) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, src).unwrap();
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(args)
        .args(["--message-format", "json", entry])
        .current_dir(&dir)
        .env("LUMEN_RUN_NATIVE", "0")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    stderr.lines().find(|l| l.starts_with('{')).unwrap_or_default().to_string()
}

/// Run `entry` in a fresh directory holding `files`; returns (stdout, stderr).
fn run_in_dir(case: &str, files: &[(&str, &str)], entry: &str) -> (String, String) {
    let dir = temp_dir().join(format!("lumen-run-{case}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, src) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, src).unwrap();
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(["run", entry])
        .current_dir(&dir)
        .env("LUMEN_RUN_NATIVE", "0")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}
