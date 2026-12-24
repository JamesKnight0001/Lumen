//! Commands, packages, error reports and program arguments.

use super::*;

#[test]
fn desktop_template_generates_named_and_current_directory_projects_without_overwriting() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let root = temp_dir().join(format!("lumen_desktop_template_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    for (name, destination) in [("Named Notes", "Named Notes"), ("Current Notes", ".")] {
        let project = root.join(name);
        let cwd = if destination == "." {
            std::fs::create_dir(&project).unwrap();
            &project
        } else {
            &root
        };
        let generated = std::process::Command::new(lumen)
            .args(["new", "--template", "desktop", destination])
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let slug = name.to_ascii_lowercase().replace(' ', "-");
        let manifest = std::fs::read_to_string(project.join("lumen.toml")).unwrap();
        assert!(manifest.contains(&format!("name = \"{slug}\"")));
        assert!(manifest.contains("entry = \"src/main.lm\""));
        let backend = std::fs::read_to_string(project.join("src/linux/ui.lm")).unwrap();
        assert!(backend.contains(&format!("org.lumen.app-{slug}")));
        let shared = std::fs::read_to_string(project.join("src/shared/notes_app.lm")).unwrap();
        assert!(shared.contains(name));
        let checked = std::process::Command::new(lumen)
            .args(["check", "src/main.lm"])
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(
            checked.status.success(),
            "src/main.lm: {}",
            String::from_utf8_lossy(&checked.stderr)
        );
        let windows_checked = std::process::Command::new(lumen)
            .args(["check", "src/main.lm", "--target", "x86_64-pc-windows-gnu"])
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(
            windows_checked.status.success(),
            "windows target: {}",
            String::from_utf8_lossy(&windows_checked.stderr)
        );
        let repeated = std::process::Command::new(lumen)
            .args(["new", "--template", "desktop", destination])
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(!repeated.status.success());
        assert_eq!(
            std::fs::read_to_string(project.join("lumen.toml")).unwrap(),
            manifest
        );
    }
    let occupied = root.join("occupied");
    std::fs::create_dir(&occupied).unwrap();
    std::fs::write(occupied.join("README.md"), "keep this file").unwrap();
    let rejected = std::process::Command::new(lumen)
        .args(["new", "--template", "desktop", "."])
        .current_dir(&occupied)
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert_eq!(
        std::fs::read_to_string(occupied.join("README.md")).unwrap(),
        "keep this file"
    );
    assert!(!occupied.join("lumen.toml").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn wave_c_cli_fmt_doc_bindgen() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join("lumen_wavec_cli_tools");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 1. fmt + fmt --check
    let lm = dir.join("sample.lm");
    std::fs::write(
        &lm,
        "# Doc for f.\npub fn f(x: int) -> int:\n\tif x > 0:\n\t\treturn x\n\treturn 0\n",
    )
    .unwrap();
    let chk_fail = std::process::Command::new(lumen)
        .args(["fmt", &lm.to_string_lossy(), "--check"])
        .output()
        .unwrap();
    assert!(!chk_fail.status.success());

    let fmt_ok = std::process::Command::new(lumen)
        .args(["fmt", &lm.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        fmt_ok.status.success(),
        "fmt failed: {}",
        String::from_utf8_lossy(&fmt_ok.stderr)
    );
    let chk_ok = std::process::Command::new(lumen)
        .args(["fmt", &lm.to_string_lossy(), "--check"])
        .output()
        .unwrap();
    assert!(chk_ok.status.success());

    // 2. doc --format md & html
    let docs_dir = dir.join("docs_out");
    for fmt_kind in ["md", "html"] {
        let doc_ok = std::process::Command::new(lumen)
            .args([
                "doc",
                &lm.to_string_lossy(),
                "-o",
                &docs_dir.to_string_lossy(),
                "--format",
                fmt_kind,
            ])
            .output()
            .unwrap();
        assert!(
            doc_ok.status.success(),
            "doc ({fmt_kind}) failed: {}",
            String::from_utf8_lossy(&doc_ok.stderr)
        );
    }
    let md_txt = std::fs::read_to_string(docs_dir.join("api.md")).unwrap();
    assert!(md_txt.contains("Doc for f.") && md_txt.contains("pub fn f(x: int) -> int"));
    let html_txt = std::fs::read_to_string(docs_dir.join("index.html")).unwrap();
    assert!(html_txt.contains("Doc for f.") && html_txt.contains("Lumen Docs"));

    // 3. bindgen + lumen check
    let hdr = dir.join("demo.h");
    std::fs::write(
        &hdr,
        "enum Flags { FLAG_NONE = 0, FLAG_FAST = 4 };\ntypedef struct { int w; int h; } Rect;\nint rect_area(const Rect *r);\n",
    )
    .unwrap();
    let gen_lm = dir.join("demo_ffi.lm");
    let bg_ok = std::process::Command::new(lumen)
        .args([
            "bindgen",
            &hdr.to_string_lossy(),
            "-o",
            &gen_lm.to_string_lossy(),
            "--lib",
            "demo",
        ])
        .output()
        .unwrap();
    assert!(
        bg_ok.status.success(),
        "bindgen failed: {}",
        String::from_utf8_lossy(&bg_ok.stderr)
    );
    let gen_txt = std::fs::read_to_string(&gen_lm).unwrap();
    assert!(gen_txt.contains("FLAG_FAST") && gen_txt.contains("struct Rect:") && gen_txt.contains("fn rect_area("));

    let chk_gen = std::process::Command::new(lumen)
        .args(["check", &gen_lm.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        chk_gen.status.success(),
        "bindgen check failed: {}",
        String::from_utf8_lossy(&chk_gen.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_m_debug_cli_and_pkg_v2() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let pid = std::process::id();
    let dir = temp_dir().join(format!("lumen_wave_m_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 1. DWARF/CodeView debug metadata (`emit --backend llvm -g`, `emit --kind freestanding -g`)
    //    and end-to-end `lumen build -g` compiling + running cleanly.
    let dbg_src = dir.join("dbg_prog.lm");
    std::fs::write(
        &dbg_src,
        "@nogc\nfn fast_add(a: i64, b: i64) -> i64:\n    let sum: i64 = a + b\n    return sum\n\nfn main():\n    let x = fast_add(20, 22)\n    print(x)\n",
    )
    .unwrap();
    let em_llvm = std::process::Command::new(lumen)
        .args(["emit", &dbg_src.to_string_lossy(), "--backend", "llvm", "-g"])
        .output()
        .unwrap();
    assert!(em_llvm.status.success(), "emit llvm -g failed");
    let ll_dbg = String::from_utf8_lossy(&em_llvm.stdout);
    assert!(ll_dbg.contains("!DICompileUnit("), "missing DICompileUnit:\n{ll_dbg}");
    assert!(ll_dbg.contains("!DISubprogram("), "missing DISubprogram");
    assert!(ll_dbg.contains("!DILocalVariable("), "missing DILocalVariable");
    assert!(ll_dbg.contains("!DILocation("), "missing DILocation");
    assert!(ll_dbg.contains("Dwarf Version"), "missing Dwarf Version");
    if cfg!(windows) {
        assert!(ll_dbg.contains("CodeView"), "missing CodeView flag");
    }

    let fs_dbg_src = dir.join("fs_dbg.lm");
    std::fs::write(
        &fs_dbg_src,
        "fn entry() -> i64:\n    let val: i64 = 7\n    return val\n",
    )
    .unwrap();
    let em_fs = std::process::Command::new(lumen)
        .args(["emit", &fs_dbg_src.to_string_lossy(), "--kind", "freestanding", "-g"])
        .output()
        .unwrap();
    assert!(em_fs.status.success(), "emit freestanding -g failed");
    let fs_ll = String::from_utf8_lossy(&em_fs.stdout);
    assert!(fs_ll.contains("!DICompileUnit(") && fs_ll.contains("!DISubprogram("));

    let dbg_exe = dir.join(if cfg!(windows) { "dbg_prog.exe" } else { "dbg_prog" });
    let b_dbg = std::process::Command::new(lumen)
        .args([
            "build",
            &dbg_src.to_string_lossy(),
            "-g",
            "-O2",
            "--backend",
            "llvm",
            "-o",
            &dbg_exe.to_string_lossy(),
        ])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        b_dbg.status.success(),
        "lumen build -g failed:\n{}",
        String::from_utf8_lossy(&b_dbg.stderr)
    );
    let b_err = String::from_utf8_lossy(&b_dbg.stderr);
    assert!(
        !b_err.contains("ignoring invalid debug info"),
        "LLVM rejected debug info:\n{b_err}"
    );
    let r_dbg = std::process::Command::new(&dbg_exe).output().unwrap();
    assert!(r_dbg.status.success());
    assert_eq!(String::from_utf8_lossy(&r_dbg.stdout).trim(), "42");

    // 2. Structured diagnostics (`--message-format json`) + `lumen doctor --json`
    let bad_src = dir.join("bad_err.lm");
    std::fs::write(&bad_src, "fn main(:\n    print(1)\n").unwrap();
    let chk_json = std::process::Command::new(lumen)
        .args(["check", &bad_src.to_string_lossy(), "--message-format", "json"])
        .output()
        .unwrap();
    assert!(!chk_json.status.success());
    let err_j = String::from_utf8_lossy(&chk_json.stderr);
    assert!(err_j.contains("\"code\":\"E0002\""), "expected E0002 JSON: {err_j}");

    let doc_json = std::process::Command::new(lumen)
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    let doc_s = String::from_utf8_lossy(&doc_json.stdout);
    assert!(doc_s.contains("\"tools\"") && doc_s.contains("\"debugger\""), "doctor json: {doc_s}");

    // 3. `lumen cov`, `lumen lint`, `lumen bench`, `lumen watch --once`, `lumen test --format json|junit`, REPL v2
    let cov_out = std::process::Command::new(lumen)
        .args(["cov", &dbg_src.to_string_lossy(), "--format", "json"])
        .output()
        .unwrap();
    assert!(cov_out.status.success(), "cov failed: {}", String::from_utf8_lossy(&cov_out.stderr));
    assert!(String::from_utf8_lossy(&cov_out.stdout).contains("\"percent\":"));

    let lint_src = dir.join("lint_sample.lm");
    std::fs::write(
        &lint_src,
        "fn helper():\n    let unused = 5\n    return 1\n",
    )
    .unwrap();
    let lint_out = std::process::Command::new(lumen)
        .args(["lint", &lint_src.to_string_lossy(), "--format", "json"])
        .output()
        .unwrap();
    assert!(lint_out.status.success());
    assert!(String::from_utf8_lossy(&lint_out.stdout).contains("L0001"));

    let bench_src = dir.join("math_bench.lm");
    std::fs::write(
        &bench_src,
        "@bench\nfn bench_add():\n    let s = 1 + 2\n",
    )
    .unwrap();
    let bench_out = std::process::Command::new(lumen)
        .args(["bench", &bench_src.to_string_lossy(), "--iters", "5", "--warmup", "1"])
        .output()
        .unwrap();
    assert!(bench_out.status.success(), "bench failed: {}", String::from_utf8_lossy(&bench_out.stderr));
    assert!(String::from_utf8_lossy(&bench_out.stdout).contains("ns/iter"));

    let watch_out = std::process::Command::new(lumen)
        .args(["watch", &dbg_src.to_string_lossy(), "--cmd", "check", "--once"])
        .output()
        .unwrap();
    assert!(watch_out.status.success());

    let test_dir = dir.join("suite");
    std::fs::create_dir_all(&test_dir).unwrap();
    let test_file = test_dir.join("sample_test.lm");
    std::fs::write(
        &test_file,
        "@test\nfn t_eq():\n    assert_eq(2 + 3, 5)\n\n@test\n@ignore\nfn t_ignored():\n    assert(false)\n\n@test\n@should_panic\nfn t_panic():\n    raise \"expected\"\n",
    )
    .unwrap();
    let t_json = std::process::Command::new(lumen)
        .args(["test", &test_dir.to_string_lossy(), "--format", "json"])
        .output()
        .unwrap();
    assert!(t_json.status.success(), "lumen test json failed: {}", String::from_utf8_lossy(&t_json.stderr));
    let tj = String::from_utf8_lossy(&t_json.stdout);
    assert!(tj.contains("\"ok\": true") && tj.contains("\"skipped\":1"), "json: {tj}");

    let t_junit = std::process::Command::new(lumen)
        .args(["test", &test_dir.to_string_lossy(), "--format", "junit"])
        .output()
        .unwrap();
    assert!(t_junit.status.success());
    assert!(String::from_utf8_lossy(&t_junit.stdout).contains("<testsuite "));

    // REPL v2 interactive commands via stdin
    use std::io::Write;
    let mut repl = std::process::Command::new(lumen)
        .arg("repl")
        .env("LUMEN_HISTORY", dir.join("repl_hist.txt"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = repl.stdin.as_mut().unwrap();
        writeln!(stdin, "let x = 42").unwrap();
        writeln!(stdin, ":type x").unwrap();
        writeln!(stdin, ":env").unwrap();
        writeln!(stdin, ":complete math.sq").unwrap();
        writeln!(stdin, ":quit").unwrap();
    }
    let repl_out = repl.wait_with_output().unwrap();
    assert!(repl_out.status.success());
    let ro = String::from_utf8_lossy(&repl_out.stdout);
    assert!(ro.contains("int") && ro.contains("x: int = 42") && ro.contains("math.sqrt"), "repl out:\n{ro}");

    // 4. Package Manager v2: install -> lockfile SHA-256 -> audit -> tamper -> audit fails
    let ws = dir.join("pkg_proj");
    let dep = dir.join("dep_lib");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(dep.join("src")).unwrap();
    std::fs::write(
        dep.join("lumen.toml"),
        "[package]\nname = \"dep_lib\"\nversion = \"0.1.0\"\nentry = \"src/lib.lm\"\n",
    )
    .unwrap();
    std::fs::write(dep.join("src/lib.lm"), "pub fn val(): return 77\n").unwrap();
    std::fs::write(
        ws.join("lumen.toml"),
        format!(
            "[package]\nname = \"pkg_proj\"\nversion = \"0.1.0\"\nentry = \"src/main.lm\"\n\n[dependencies]\ndep_lib = {{ path = \"{}\" }}\n",
            dep.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    std::fs::write(ws.join("src/main.lm"), "import dep_lib\nfn main():\n    print(dep_lib.val())\n").unwrap();

    let inst = std::process::Command::new(lumen)
        .arg("install")
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(inst.status.success(), "install failed: {}", String::from_utf8_lossy(&inst.stderr));
    let lock_txt = std::fs::read_to_string(ws.join("lumen.lock")).unwrap();
    assert!(lock_txt.contains("tree_sha256 = "), "missing tree_sha256 in lockfile:\n{lock_txt}");

    let aud_ok = std::process::Command::new(lumen)
        .arg("audit")
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(aud_ok.status.success(), "audit should pass: {}", String::from_utf8_lossy(&aud_ok.stderr));

    let locked_ok = std::process::Command::new(lumen)
        .args(["install", "--locked", "--offline"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(locked_ok.status.success());

    let pub_dry = std::process::Command::new(lumen)
        .args(["publish", "--dry-run"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(pub_dry.status.success());
    let tree_out = std::process::Command::new(lumen)
        .arg("tree")
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(tree_out.status.success());
    assert!(String::from_utf8_lossy(&tree_out.stdout).contains("dep_lib"));

    // Tamper dep file and confirm `lumen audit` + `lumen install --locked` reject it
    std::fs::write(dep.join("src/lib.lm"), "pub fn val(): return 999\n").unwrap();
    let aud_bad = std::process::Command::new(lumen)
        .arg("audit")
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(!aud_bad.status.success(), "audit must reject tampered file");
    let locked_bad = std::process::Command::new(lumen)
        .args(["install", "--locked", "--offline"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(!locked_bad.status.success(), "locked install must reject tampered file");

    let cln = std::process::Command::new(lumen)
        .arg("clean")
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(cln.status.success());

    let _ = std::fs::remove_dir_all(&dir);
}

/// `lumen run` executes a program that starts OS threads as a temporary
/// native build, since interpreter and VM values are single-threaded.
#[test]
fn run_executes_thread_spawn_programs_natively() {
    let src = "import thread\n\nfn work(n):\n    return n * n\n\nfn main():\n    let hs = [thread.spawn(work, i) for i in 0..8]\n    let total = 0\n    for h in hs:\n        total += thread.join(h)\n    print(\"total\", total)\n";
    let path = temp_dir().join(format!("lumen_run_threads_{}.lm", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let out = std::process::Command::new(lumen)
        .args(["run", &path.to_string_lossy()])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "total 140");
}

/// Errors inside an imported module name that module's file and line on
/// every engine. They once showed the entry file's line with the same
/// number (or, natively after a `try`, a stale line from the caller).
#[test]
fn module_errors_name_their_file() {
    let dir = temp_dir().join(format!("lumen_modline_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("helper.lm"),
        "# helper\n\nfn check(n: int) -> int:\n    if n > 2:\n        raise f\"too big: {n}\"\n    return n\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.lm"),
        "import helper\n\nfn safe(n: int):\n    try:\n        print(helper.check(n))\n    catch e:\n        print(\"caught\", e)\n\nfn main():\n    safe(9)\n    print(helper.check(5))\n",
    )
    .unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    for args in [vec!["run", "main.lm"], vec!["run", "--interp", "main.lm"]] {
        let out = std::process::Command::new(lumen).args(&args).current_dir(&dir).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("helper.lm:5"), "{args:?}: {err}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("caught too big: 9"));
    }
    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &b in backends {
        let exe = dir.join(format!("m_{b}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args(["build", "main.lm", "--backend", b, "-o"])
            .arg(&exe)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(bld.status.success(), "{b}: {}", String::from_utf8_lossy(&bld.stderr));
        let out = std::process::Command::new(&exe).current_dir(&dir).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("helper.lm:5"), "{b}: {err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_files_start_without_cycles_left_by_earlier_files() {
    // One worker runs the files one after another on the same thread. Each
    // file leaves 100 garbage list cycles behind; the next file must not
    // see them registered (MEM-03).
    let dir = temp_dir().join(format!("lumen-cycle-isolation-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let body = "import gc\n\n@test\nfn starts_clean():\n    let start = gc.live()\n    assert_eq(start < 5, true)\n    for i in 0..50:\n        let x = []\n        let y = [x]\n        x.append(y)\n";
    for name in ["a_test.lm", "b_test.lm", "c_test.lm"] {
        std::fs::write(dir.join(name), body).unwrap();
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(["test", &dir.to_string_lossy(), "--jobs", "1"])
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "a later test file saw earlier cycles:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn diagnostic_span_names_the_imported_file_among_identical_basenames() {
    let d = diagnostic_json(
        "basenames",
        &[
            ("a/util.lm", "pub fn ok() -> int:\n    return 1\n"),
            ("b/util.lm", "pub fn ok() -> int:\n    return 2\n\npub fn bad() -> int:\n    let s: int = \"x\"\n    return s\n"),
            ("main.lm", "import a.util as ua\nimport b.util as ub\n\nfn main():\n    print(ua.ok() + ub.bad())\n"),
        ],
        &["check"],
        "main.lm",
    );
    assert!(d.contains(r#""file":"b/util.lm""#), "{d}");
    assert!(d.contains(r#""line":5"#), "{d}");
    assert!(d.contains("in bad:") && !d.contains("__lm_m"), "{d}");
}

#[test]
fn repl_keeps_imports_for_later_lines() {
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("lumen_repl_imports_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("counter.lm"),
        "static mut COUNT: int = 0\nfn next():\n    COUNT = COUNT + 1\n    return COUNT\n",
    )
    .unwrap();
    let mut repl = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .arg("repl")
        .current_dir(&dir)
        .env("LUMEN_HISTORY", dir.join("history.txt"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let lines = [
        "import toml",
        "toml.parse(\"a = 1\")",
        "import math as m",
        "m.sqrt(16.0)",
        "from json import parse as read, stringify",
        "read(\"[5, 6]\")",
        "import counter",
        "counter.next() + 100",
        "counter.next() + 100",
        "let read = 70",
        "read + 7",
        "stringify([8])",
        "import nowhere",
        "m.sqrt(81.0)",
    ];
    let mut stdin = repl.stdin.take().unwrap();
    stdin.write_all((lines.join("\n") + "\n").as_bytes()).unwrap();
    drop(stdin);
    let out = repl.wait_with_output().unwrap();
    let shown = String::from_utf8_lossy(&out.stdout).replace("lumen> ", "");
    let values: Vec<&str> = shown.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let expected = ["{\"a\": 1}", "4.0", "[5, 6]", "101", "102", "77", "[8]", "9.0", "bye."];
    let errors = String::from_utf8_lossy(&out.stderr);
    assert_eq!(values[1..], expected, "{errors}");
    assert!(errors.contains("module 'nowhere' not found") && errors.lines().count() == 1, "{errors}");
}

#[test]
fn builtins_that_cannot_be_values_say_what_to_write() {
    let cases = [
        ("let f = max", "pass a function that calls it, such as `fn(x) = max(x)`"),
        ("let f = time.now", "`time.now` is a function: write `time.now()` for its value"),
        ("let f = math.sqroot", "module 'math' has no function 'sqroot'; did you mean 'sqrt'?"),
        ("print(type(1) == int)", "write `type(x) == \"i64\"`"),
        ("from math import sqroot", "module 'math' has no function 'sqroot'; did you mean 'sqrt'?"),
    ];
    for (line, expected) in cases {
        let source = format!("import math\n{line}\n");
        let message = match lumenc::compile(&source, std::path::Path::new("."), true) {
            Ok(_) => panic!("{line} compiles"),
            Err(e) => e.to_string(),
        };
        assert!(message.contains(expected), "{line}: {message}");
        assert!(message.contains("line 2"), "{line}: {message}");
    }
}

#[test]
fn diagnostic_span_type_errors_carry_their_line_and_code() {
    let d = diagnostic_json(
        "type",
        &[("t.lm", "fn main():\n    let x: int = \"line 99\"\n")],
        &["check"],
        "t.lm",
    );
    assert!(d.contains(r#""code":"E0004""#) && d.contains(r#""kind":"type""#), "{d}");
    assert!(d.contains(r#""file":"t.lm""#) && d.contains(r#""line":2"#), "{d}");
}

#[test]
fn diagnostic_span_points_inside_a_transformed_loop() {
    let d = diagnostic_json(
        "loop",
        &[("l.lm", "fn main():\n    let total = 0\n    for i in 0..3:\n        total += i\n        if total > 1:\n            let t: str = 5\n")],
        &["check"],
        "l.lm",
    );
    assert!(d.contains(r#""line":6"#), "{d}");
}

#[test]
fn diagnostic_span_counts_lines_after_unicode_and_ignores_line_text_in_messages() {
    let uni = diagnostic_json(
        "unicode",
        &[("u.lm", "# h\u{e9}llo \u{2713}\n\nfn main():\n    let s = \"w\u{f6}rld \u{1F642}\"\n    let xs = [1]\n    print(xs[5])\n")],
        &["run", "--vm"],
        "u.lm",
    );
    assert!(uni.contains(r#""line":6"#), "{uni}");
    let text = diagnostic_json(
        "linetext",
        &[("r.lm", "fn main():\n    let n = 1\n    raise \"failed at line 99\"\n")],
        &["run", "--vm"],
        "r.lm",
    );
    assert!(text.contains(r#""line":3"#), "{text}");
}

/// `os.args()` in a built executable returns the arguments as UTF-8 text. On
/// Windows the C runtime's `argv` is in the ANSI code page (COMPAT-12).
#[test]
fn native_executables_receive_unicode_and_quoted_arguments() {
    let dir = temp_dir().join(format!("lumen_native_args_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("args.lm");
    std::fs::write(
        &lm,
        "import os\nlet args = os.args()\nfor i in 1..args.len():\n    print(\"[\" + args[i] + \"]\")\n",
    )
    .unwrap();
    let args = [
        "café ✓",
        "",
        "日本語",
        "😀",
        "plain",
        "two words",
        "tab\there",
        r#"say "hi""#,
        r#"""#,
        r"C:\dir\",
        r"C:\my dir\",
        r"\\share\\x",
        r#"back\"slash"#,
        r#"two\\" end"#,
        "*.lm",
        "",
    ];
    let expected: String = args.iter().map(|a| format!("[{a}]\n")).collect();
    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for backend in backends {
        let exe = dir.join(format!("args_{backend}{}", std::env::consts::EXE_SUFFIX));
        let build = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
            .arg("build")
            .arg(&lm)
            .args(["--backend", backend, "-o"])
            .arg(&exe)
            .output()
            .unwrap();
        assert!(build.status.success(), "{backend}: {}", String::from_utf8_lossy(&build.stderr));
        let run = |cmd: &mut std::process::Command| {
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "{backend}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
        };
        assert_eq!(run(std::process::Command::new(&exe).args(args)), expected, "{backend}");

        #[cfg(windows)]
        {
            use std::os::windows::{ffi::OsStringExt, process::CommandExt};
            // Quotes inside a word, a doubled quote in a quoted part, runs of
            // blanks, backslashes before a quote, and an unclosed quote.
            let raw = "  a\"b c\"d \t \"x\"\"y\" e\\\\\\\"f \"g\\\\\" \"h i";
            assert_eq!(
                run(std::process::Command::new(&exe).raw_arg(raw)),
                "[ab cd]\n[x\"y]\n[e\\\"f]\n[g\\]\n[h i]\n",
                "{backend}"
            );
            // An unpaired surrogate has no UTF-8 form.
            let lone = std::ffi::OsString::from_wide(&[0x61, 0xD800, 0x62]);
            assert_eq!(
                run(std::process::Command::new(&exe).arg(lone)),
                "[a\u{FFFD}b]\n",
                "{backend}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Environment variables, file names, program names and command lines cross the
/// process boundary as UTF-8 text on every engine, with the optimizer on and
/// off (COMPAT-13). This test sets them up and checks them from outside: a
/// program that writes and reads with the same wrong encoding agrees with itself.
#[test]
fn unicode_environment_paths_and_processes_match_on_every_engine() {
    use std::process::Command;
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let base = temp_dir().join(format!("lumen_unicode_os_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let suffix = std::env::consts::EXE_SUFFIX;
    let native: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    let build = |source: &std::path::Path, backend: &str, optimize: bool, exe: &std::path::Path| {
        let mut cmd = Command::new(lumen);
        cmd.arg("build").arg(source).args(["--backend", backend, "-o"]).arg(exe);
        cmd.env_remove("LUMEN_NO_OPT");
        if !optimize {
            cmd.env("LUMEN_NO_OPT", "1");
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{backend}: {}", String::from_utf8_lossy(&out.stderr));
    };

    let child_lm = base.join("child.lm");
    std::fs::write(
        &child_lm,
        // Some shells drop a variable whose name is not plain ASCII.
        "import os\nlet own = os.getenv(\"LUMEN_ENFANT_✓\")\n\
         print(os.getenv(\"LUMEN_ENFANT\") if own == nil else own, os.args()[1])\nos.exit(7)\n",
    )
    .unwrap();
    let child = base.join(format!("child{suffix}"));
    build(&child_lm, "llvm", true, &child);

    let parent_lm = base.join("parent.lm");
    std::fs::write(
        &parent_lm,
        r#"import os
import fs
import proc
import mem
import cffi
let windows = os.platform() == "windows"
let child = "./écho✓" + (".exe" if windows else "")
print(os.getenv("LUMEN_ENTRÉE_✓"), os.environ()["LUMEN_ENTRÉE_✓"])
print(os.cwd().endswith("dossier é✓"), os.listdir("données ✓"))
print(os.read("données ✓/café ✓.txt"), fs.stat("données ✓/café ✓.txt")["size"])
let view = mem.mmap_ro("données ✓/café ✓.txt")
print(mem.mmap_size(view), mem.munmap(view))
let made = mem.mmap_rw("données ✓/carte ✓.bin", 4)
print(mem.mmap_size(made), mem.munmap(made))
print(os.mkdir("sortie ✓"), os.write("sortie ✓/un ✓.txt", "écrit ✓"), os.rename("sortie ✓/un ✓.txt", "sortie ✓/deux ✓.txt"))
print(fs.copy("données ✓/café ✓.txt", "sortie ✓/copie ✓.txt"), os.remove("données ✓/café ✓.txt"))

print(os.setenv("LUMEN_ENFANT_✓", "hérité ✓"), os.setenv("LUMEN_ENFANT", "hérité ✓"))
let ran = proc.run(child, ["argument é ✓"])
print(ran["status"], ran["stdout"].trim())
let started = proc.spawn(child, ["lancé ✓"])
print(proc.read_stdout(started, 1000).trim(), proc.wait(started))
let shell = child.replace("/", "\\") if windows else child
print(os.exec(shell + " exec✓").trim())
print(proc.shell(shell + " shell✓")["stdout"].trim())
print(os.system(shell + " system✓ > redirigé✓.txt"), os.read("redirigé✓.txt").trim())
print(os.setenv("PATH", os.cwd()), proc.which("écho✓").endswith("dossier é✓/" + child[2:]))
print(proc.run("absent ✓", [])["status"], proc.spawn("absent ✓", []), proc.output("absent ✓", []))
if windows:
    print(proc.run("absent ✓", [])["stderr"])
    print(proc.run("./absent ✓/x.exe", [])["stderr"])
    let library = cffi.dlopen("./module ✓.dll")
    print(library != 0, cffi.dlerror() == "")
    print(cffi.dlopen("./absent ✓.dll"), cffi.dlerror())
"#,
    )
    .unwrap();

    let mut reference: Option<String> = None;
    for engine in ["interp", "vm"].iter().chain(native) {
        for optimize in [true, false] {
            let name = format!("{engine}, optimizer {optimize}");
            let cwd = base.join("dossier é✓");
            let _ = std::fs::remove_dir_all(&cwd);
            std::fs::create_dir_all(cwd.join("données ✓")).unwrap();
            std::fs::write(cwd.join("données ✓/café ✓.txt"), "crème ✓").unwrap();
            std::fs::copy(&child, cwd.join(format!("écho✓{suffix}"))).unwrap();
            #[cfg(windows)]
            std::fs::copy(
                std::path::Path::new(&std::env::var("SystemRoot").unwrap())
                    .join("System32/version.dll"),
                cwd.join("module ✓.dll"),
            )
            .unwrap();

            let mut cmd = if native.contains(engine) {
                let exe = base.join(format!("parent_{engine}_{optimize}{suffix}"));
                build(&parent_lm, engine, optimize, &exe);
                Command::new(exe)
            } else {
                let mut cmd = Command::new(lumen);
                cmd.args(["run", &format!("--{engine}")]).arg(&parent_lm);
                cmd.env("LUMEN_RUN_NATIVE", "0").env("LUMEN_VM_STRICT", "1");
                cmd.env_remove("LUMEN_NO_OPT");
                if !optimize {
                    cmd.env("LUMEN_NO_OPT", "1");
                }
                cmd
            };
            let out = cmd
                .current_dir(&cwd)
                .env("LUMEN_ENTRÉE_✓", "reçu é ✓ 日本語 😀")
                .output()
                .unwrap();
            assert!(out.status.success(), "{name}: {}", String::from_utf8_lossy(&out.stderr));
            let text = String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n");
            for line in [
                "reçu é ✓ 日本語 😀 reçu é ✓ 日本語 😀",
                "true [\"café ✓.txt\"]",
                "crème ✓ 10",
                "7 hérité ✓ argument é ✓",
                "hérité ✓ lancé ✓ 7",
                "hérité ✓ exec✓",
                "hérité ✓ shell✓",
            ] {
                assert!(text.lines().any(|l| l == line), "{name}: no line {line:?} in\n{text}");
            }
            assert_eq!(&text, reference.get_or_insert(text.clone()), "{name}");

            assert_eq!(std::fs::read(cwd.join("sortie ✓/deux ✓.txt")).unwrap(), "écrit ✓".as_bytes(), "{name}");
            assert_eq!(std::fs::read(cwd.join("sortie ✓/copie ✓.txt")).unwrap(), "crème ✓".as_bytes(), "{name}");
            assert_eq!(std::fs::metadata(cwd.join("données ✓/carte ✓.bin")).unwrap().len(), 4, "{name}");
            assert!(!cwd.join("données ✓/café ✓.txt").exists(), "{name}");
        }
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn lumen_test_names_the_imported_file_and_line() {
    let dir = temp_dir().join("test_names_import");
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(dir.join("tests/broken.lm"), "\n\nlet while = 1\n").unwrap();
    std::fs::write(
        dir.join("tests/first_test.lm"),
        "import broken\n\n@test\nfn passes():\n    assert(true)\n",
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
        .arg("test")
        .current_dir(&dir)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(text.contains("tests/broken.lm line 3, col 5: `while` is a keyword"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `lumen run` reads its own flags only before `--`. What follows belongs to
/// the program, also when it looks like a flag of `lumen`.
#[test]
fn run_passes_everything_after_two_dashes_to_the_program() {
    let dir = temp_dir().join(format!("lumen_run_dashes_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("args.lm"), "import os\nprint(\",\".join(os.user_args()))\n").unwrap();
    // A program with threads runs as a native build.
    std::fs::write(
        dir.join("threads.lm"),
        "import os\nimport thread\n\nfn idle(n):\n    return n\n\nthread.join(thread.spawn(idle, 1))\nprint(\",\".join(os.user_args()))\n",
    )
    .unwrap();
    let flags = [
        "--", "--vm", "--interp", "--allow-fallback", "--engine", "x", "--engine=y",
        "--message-format", "json", "--",
    ];
    for file in ["args.lm", "threads.lm"] {
        for engine in ["--vm", "--interp"] {
            if file == "threads.lm" && engine == "--interp" {
                continue;
            }
            let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
                .args(["run", engine, file])
                .args(flags)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "{file} {engine}: {}", String::from_utf8_lossy(&out.stderr));
            assert_eq!(
                String::from_utf8_lossy(&out.stdout).trim(),
                flags.join(","),
                "{file} {engine}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `xs[1..]` reads like a slice from other languages; the error says how a
/// slice is written.
#[test]
fn an_open_ended_range_in_an_index_names_the_slice_syntax() {
    for (name, index, slice) in [
        ("open_end", "1..", "`xs[1:]`"),
        ("open_start", "..2", "`xs[:2]`"),
        ("inclusive", "1..=", "`xs[1:]`"),
    ] {
        let source = format!("let xs = [1, 2, 3]\nprint(xs[{index}])\n");
        let d = diagnostic_json(name, &[("s.lm", &source)], &["check"], "s.lm");
        assert!(d.contains("slice") && d.contains(slice), "{index}: {d}");
        assert!(d.contains(r#""line":2"#), "{index}: {d}");
    }
}
