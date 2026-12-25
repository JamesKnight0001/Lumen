//! CLI productivity tools: `bench`, `cov`, `lint`, `watch`, `clean`, REPL v2,
//! and parallel multi-backend `lumen test`.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use lumenc::{ast, builtins, codegen, interp, llvmgen};

fn esc_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn esc_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn entry_dir_of(file: &Path) -> PathBuf {
    file.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

fn walk_lm_files(root: &Path, suffix_filter: Option<&[&str]>, out: &mut Vec<PathBuf>) {
    if root.is_file() {
        out.push(root.to_path_buf());
        return;
    }
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if matches!(
                name,
                "lumen_modules" | "target" | ".lumen_cache" | ".git" | "node_modules"
            ) {
                continue;
            }
            walk_lm_files(&p, suffix_filter, out);
        } else if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
            if !name.ends_with(".lm") {
                continue;
            }
            if let Some(pats) = suffix_filter {
                let matched = pats.iter().any(|pat| {
                    if let Some(pre) = pat.strip_suffix('*') {
                        name.starts_with(pre)
                    } else if let Some(suf) = pat.strip_prefix('*') {
                        name.ends_with(suf)
                    } else {
                        name == *pat
                    }
                });
                if !matched {
                    continue;
                }
            }
            out.push(p);
        }
    }
}

pub fn discover_test_files(target: &Path) -> Vec<PathBuf> {
    if target.is_file() {
        return vec![target.to_path_buf()];
    }
    let search_dirs = if target == Path::new(".") {
        let tests_dir = target.join("tests");
        if tests_dir.is_dir() {
            vec![tests_dir]
        } else {
            vec![target.to_path_buf()]
        }
    } else {
        vec![target.to_path_buf()]
    };
    let mut found = Vec::new();
    for d in search_dirs {
        walk_lm_files(&d, Some(&["test_*", "*_test.lm"]), &mut found);
    }
    found.sort();
    found.dedup();
    found
}

fn discover_bench_files(target: &Path) -> Vec<PathBuf> {
    if target.is_file() {
        return vec![target.to_path_buf()];
    }
    let mut found = Vec::new();
    walk_lm_files(target, Some(&["bench_*", "*_bench.lm"]), &mut found);
    found.sort();
    found.dedup();
    found
}

#[derive(Clone, Debug)]
pub struct TestCaseInfo {
    name: String,
    ignored: bool,
    should_panic: bool,
}

pub fn build_test_harness_source_v2(
    src: &str,
    parsed: &ast::Program,
    cases: &[TestCaseInfo],
    run_ignored: bool,
) -> (String, usize) {
    let has_assert_eq = parsed
        .iter()
        .any(|it| matches!(it, ast::Item::Fn(f) if f.name == "assert_eq"));

    let mut out = src.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if !has_assert_eq {
        out.push_str(
            "\nfn assert_eq(a, b):\n    if a != b:\n        raise f\"assert_eq failed: {a} != {b}\"\n",
        );
    }

    let active: Vec<&TestCaseInfo> = cases
        .iter()
        .filter(|c| !c.ignored || run_ignored)
        .collect();
    let skipped = cases.len().saturating_sub(active.len());

    out.push_str("\nfn main():\n    mut __passed = 0\n    mut __failed = 0\n");
    for c in cases {
        if c.ignored && !run_ignored {
            out.push_str(&format!("    print(\"  skip {} (ignored)\")\n", c.name));
        }
    }
    for c in &active {
        let name = &c.name;
        if c.should_panic {
            out.push_str(&format!(
                "    try:\n        {name}()\n        print(\"  FAIL {name}: expected panic but completed\")\n        __failed += 1\n    catch __e:\n        print(\"  ok   {name} (should_panic)\")\n        __passed += 1\n"
            ));
        } else {
            out.push_str(&format!(
                "    try:\n        {name}()\n        print(\"  ok   {name}\")\n        __passed += 1\n    catch __e:\n        print(f\"  FAIL {name}: {{__e}}\")\n        __failed += 1\n"
            ));
        }
    }
    out.push_str("    if __failed > 0:\n        raise f\"{__failed} test(s) failed\"\n");
    (out, skipped)
}

#[derive(Clone, Debug)]
struct FileTestOutcome {
    file: String,
    ok: bool,
    tests_total: usize,
    tests_skipped: usize,
    duration_ms: f64,
    backends_ok: Vec<String>,
    error: Option<String>,
}

fn run_native_harness(
    prog: &ast::Program,
    use_llvm: bool,
    rt_src: &str,
    file: &str,
) -> Result<(), String> {
    let mut prog = prog.clone();
    lumenc::unset::check_program(&mut prog, lumenc::unset::Scope::All);
    let private = lumenc::private_dir::PrivateDir::new("lumen-test")
        .map_err(|e| format!("cannot create a temporary directory: {e}"))?;
    let tmp_dir = private.path();
    let rt_path = tmp_dir.join("runner_rt.c");
    std::fs::write(&rt_path, rt_src).map_err(|e| format!("write rt: {e}"))?;
    let exe_name = if cfg!(windows) {
        "runner.exe"
    } else {
        "runner"
    };
    let exe_path = tmp_dir.join(exe_name);
    if use_llvm {
        let clang = lumenc::llvm::find_clang()
            .ok_or_else(|| "clang not found".to_string())?;
        let host_triple = if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            "x86_64-pc-windows-gnu"
        } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            "x86_64-unknown-linux-gnu"
        } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
            "aarch64-unknown-linux-gnu"
        } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
            "x86_64-apple-darwin"
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            "aarch64-apple-darwin"
        } else {
            "x86_64-pc-windows-gnu"
        };
        let ll = llvmgen::LlvmGen::new()
            .with_target(host_triple)
            .generate(&prog)
            .map_err(|e| format!("llvm compile: {e}"))?;
        let ll_path = tmp_dir.join("runner.ll");
        std::fs::write(&ll_path, ll).map_err(|e| format!("write ll: {e}"))?;
        let mut cmd = Command::new(&clang.program);
        if let Some(dir) = &clang.bin_dir {
            let cur = std::env::var_os("PATH").unwrap_or_default();
            let mut joined = dir.as_os_str().to_os_string();
            joined.push(if cfg!(windows) { ";" } else { ":" });
            joined.push(cur);
            cmd.env("PATH", joined);
        }
        cmd.args([
            "-O2",
            "-Wno-override-module",
            "-o",
            &exe_path.to_string_lossy(),
            &ll_path.to_string_lossy(),
            &rt_path.to_string_lossy(),
        ]);
        if cfg!(windows) {
            cmd.args(["-fuse-ld=lld", "-Wl,/Brepro", "-lm", "-lws2_32"]);
        } else if cfg!(target_os = "macos") {
            cmd.arg("-lm");
        } else {
            cmd.args(["-rdynamic", "-lm", "-lpthread", "-ldl"]);
        }
        crate::apply_native_manifest_args(&mut cmd, file);
        crate::apply_extlibs(&mut cmd, &prog);
        let out = cmd.output().map_err(|e| format!("spawn clang: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "clang failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    } else {
        let cc = lumenc::toolchain::find_cc().ok_or_else(|| "gcc not found".to_string())?;
        let asm = codegen::Codegen::new()
            .generate(&prog)
            .map_err(|e| format!("asm compile: {e}"))?;
        let s_path = tmp_dir.join("runner.s");
        std::fs::write(&s_path, asm).map_err(|e| format!("write asm: {e}"))?;
        let mut cmd = Command::new(&cc.program);
        if let Some(dir) = &cc.bin_dir {
            let cur = std::env::var_os("PATH").unwrap_or_default();
            let mut joined = dir.as_os_str().to_os_string();
            joined.push(if cfg!(windows) { ";" } else { ":" });
            joined.push(cur);
            cmd.env("PATH", joined);
        }
        cmd.args([
            "-O2",
            "-o",
            &exe_path.to_string_lossy(),
            &s_path.to_string_lossy(),
            &rt_path.to_string_lossy(),
            "-lm",
        ]);
        if cfg!(windows) {
            cmd.arg("-lws2_32");
        }
        crate::apply_native_manifest_args(&mut cmd, file);
        crate::apply_extlibs(&mut cmd, &prog);
        let out = cmd.output().map_err(|e| format!("spawn gcc: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "gcc failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    let ro = Command::new(&exe_path)
        .output()
        .map_err(|e| format!("run native: {e}"))?;
    if !ro.status.success() {
        return Err(format!(
            "exit {}: {}{}",
            ro.status,
            String::from_utf8_lossy(&ro.stdout),
            String::from_utf8_lossy(&ro.stderr)
        ));
    }
    Ok(())
}

pub fn run_tests_cmd_v2(args: &[String], rt_src: &str) {
    let mut target: Option<String> = None;
    let mut filter: Option<String> = None;
    let mut all_backends = false;
    let mut run_ignored = false;
    let mut jobs: Option<usize> = None;
    let mut format = "text".to_string();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--all-backends" => all_backends = true,
            "--ignored" => run_ignored = true,
            "--filter" => {
                filter = args.get(i + 1).cloned();
                i += 1;
            }
            a if a.starts_with("--filter=") => {
                filter = a.strip_prefix("--filter=").map(String::from);
            }
            "--jobs" | "-j" => {
                jobs = args.get(i + 1).and_then(|s| s.parse::<usize>().ok());
                i += 1;
            }
            a if a.starts_with("--jobs=") => {
                jobs = a.strip_prefix("--jobs=").and_then(|s| s.parse::<usize>().ok());
            }
            "--format" => {
                if let Some(v) = args.get(i + 1) {
                    format = v.to_ascii_lowercase();
                }
                i += 1;
            }
            a if a.starts_with("--format=") => {
                format = a["--format=".len()..].to_ascii_lowercase();
            }
            a if !a.starts_with('-') => target = Some(a.to_string()),
            other => crate::fatal(&format!("unknown `lumen test` flag '{other}'")),
        }
        i += 1;
    }

    let root = Path::new(target.as_deref().unwrap_or("."));
    let files = discover_test_files(root);
    if files.is_empty() {
        crate::fatal(&format!(
            "no test files (*_test.lm / test_*.lm) found under {}",
            root.display()
        ));
    }

    let optimize = std::env::var("LUMEN_NO_OPT").as_deref() != Ok("1");
    let start_all = Instant::now();
    let max_workers = jobs.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 4))
            .unwrap_or(2)
    });
    let next_idx = Mutex::new(0usize);
    let outcomes: Mutex<Vec<FileTestOutcome>> = Mutex::new(Vec::new());

    std::thread::scope(|s| {
        let workers = max_workers.min(files.len()).max(1);
        for wid in 0..workers {
            let files_ref = &files;
            let filter_ref = &filter;
            let next_ref = &next_idx;
            let out_ref = &outcomes;
            std::thread::Builder::new()
                .name(format!("lumen-test-{wid}"))
                .stack_size(256 * 1024 * 1024)
                .spawn_scoped(s, move || loop {
                    let idx = {
                        let mut g = next_ref.lock().unwrap();
                        let cur = *g;
                        *g += 1;
                        cur
                    };
                    if idx >= files_ref.len() {
                        break;
                    }
                    let file_path = &files_ref[idx];
                    let fstart = Instant::now();
                    let file_str = file_path.display().to_string();
                    let src = match lumenc::file_lookup::read_text(file_path) {
                        Ok(s) => s,
                        Err(e) => {
                            out_ref.lock().unwrap().push(FileTestOutcome {
                                file: file_str,
                                ok: false,
                                tests_total: 0,
                                tests_skipped: 0,
                                duration_ms: fstart.elapsed().as_secs_f64() * 1000.0,
                                backends_ok: Vec::new(),
                                error: Some(e.to_string()),
                            });
                            continue;
                        }
                    };
                    let parsed = match lumenc::parse_program(&src) {
                        Ok(p) => p,
                        Err(e) => {
                            out_ref.lock().unwrap().push(FileTestOutcome {
                                file: file_str,
                                ok: false,
                                tests_total: 0,
                                tests_skipped: 0,
                                duration_ms: fstart.elapsed().as_secs_f64() * 1000.0,
                                backends_ok: Vec::new(),
                                error: Some(e.to_string()),
                            });
                            continue;
                        }
                    };

                    let cases: Vec<TestCaseInfo> = parsed
                        .iter()
                        .filter_map(|it| match it {
                            ast::Item::Fn(f) if f.has_attr("test") => Some(TestCaseInfo {
                                name: f.name.clone(),
                                ignored: f.has_attr("ignore"),
                                should_panic: f.has_attr("should_panic"),
                            }),
                            _ => None,
                        })
                        .filter(|c| match filter_ref {
                            Some(pat) => c.name.contains(pat.as_str()),
                            None => true,
                        })
                        .collect();

                    let has_main = parsed
                        .iter()
                        .any(|it| matches!(it, ast::Item::Fn(f) if f.name == "main"));
                    let mut use_cases = cases;
                    if has_main {
                        use_cases.clear();
                    }
                    if use_cases.is_empty() && !has_main {
                        continue;
                    }

                    let (wrapped, skipped) =
                        build_test_harness_source_v2(&src, &parsed, &use_cases, run_ignored);
                    let base_dir = entry_dir_of(file_path);

                    let mut backends_ok = Vec::new();
                    let mut err_msg: Option<String> = None;

                    let compiled = lumenc::compile(&wrapped, &base_dir, optimize);
                    match compiled {
                        Err(e) => err_msg = Some(e.to_string()),
                        Ok(prog) => {
                            let mut it = interp::Interp::new();
                            match it.run(&prog) {
                                Ok(()) => backends_ok.push("interp".into()),
                                Err(e) => err_msg = Some(format!("interpreter: {e}")),
                            }
                            // Each file starts from an empty cycle registry on
                            // this worker thread, whatever ran before it.
                            drop(it);
                            lumenc::cycles::release_unreachable();
                            if err_msg.is_none() && all_backends {
                                match lumenc::vm::run(&prog) {
                                    Ok(()) => backends_ok.push("vm".into()),
                                    Err(ref e) if e.starts_with("unsupported in vm:") => {}
                                    Err(e) => err_msg = Some(format!("vm: {e}")),
                                }
                                lumenc::cycles::release_unreachable();
                            }
                            if err_msg.is_none() && all_backends && lumenc::llvm::find_clang().is_some() {
                                let r = run_native_harness(&prog, true, rt_src, &file_path.to_string_lossy());
                                match r {
                                    Ok(()) => backends_ok.push("llvm".into()),
                                    Err(e) => err_msg = Some(format!("llvm: {e}")),
                                }
                            }
                            if err_msg.is_none()
                                && all_backends
                                && cfg!(windows)
                                && lumenc::toolchain::find_cc().is_some()
                            {
                                let r = run_native_harness(&prog, false, rt_src, &file_path.to_string_lossy());
                                match r {
                                    Ok(()) => backends_ok.push("asm".into()),
                                    Err(ref e)
                                        if e.contains("require the LLVM backend")
                                            || e.contains("requires the LLVM backend") => {}
                                    Err(e) => err_msg = Some(format!("asm: {e}")),
                                }
                            }
                        }
                    }

                    out_ref.lock().unwrap().push(FileTestOutcome {
                        file: file_str,
                        ok: err_msg.is_none(),
                        tests_total: if use_cases.is_empty() { 1 } else { use_cases.len() },
                        tests_skipped: skipped,
                        duration_ms: fstart.elapsed().as_secs_f64() * 1000.0,
                        backends_ok,
                        error: err_msg.map(|e| lumenc::srcmap::readable(&e)),
                    });
                })
                .expect("spawn test worker");
        }
    });

    let mut results = outcomes.into_inner().unwrap();
    results.sort_by(|a, b| a.file.cmp(&b.file));
    let passed_files = results.iter().filter(|r| r.ok).count();
    let failed_files = results.iter().filter(|r| !r.ok).count();
    let elapsed = start_all.elapsed();

    match format.as_str() {
        "json" => {
            println!("{{");
            println!("  \"schema\": 1,");
            println!("  \"ok\": {},", failed_files == 0);
            println!("  \"passed\": {passed_files},");
            println!("  \"failed\": {failed_files},");
            println!("  \"duration_ms\": {:.2},", elapsed.as_secs_f64() * 1000.0);
            println!("  \"suites\": [");
            for (k, r) in results.iter().enumerate() {
                let comma = if k + 1 < results.len() { "," } else { "" };
                let err_json = match &r.error {
                    Some(e) => format!("\"{}\"", esc_json(e)),
                    None => "null".to_string(),
                };
                let bk: Vec<String> = r
                    .backends_ok
                    .iter()
                    .map(|b| format!("\"{}\"", esc_json(b)))
                    .collect();
                println!(
                    "    {{\"file\":\"{}\",\"ok\":{},\"tests\":{},\"skipped\":{},\"duration_ms\":{:.2},\"backends\":[{}],\"error\":{err_json}}}{comma}",
                    esc_json(&r.file),
                    r.ok,
                    r.tests_total,
                    r.tests_skipped,
                    r.duration_ms,
                    bk.join(","),
                );
            }
            println!("  ]");
            println!("}}");
        }
        "junit" => {
            println!(
                "<testsuite name=\"lumen\" tests=\"{}\" failures=\"{}\" time=\"{:.3}\">",
                results.len(),
                failed_files,
                elapsed.as_secs_f64()
            );
            for r in &results {
                let fname = esc_xml(&r.file);
                if let Some(err) = &r.error {
                    println!(
                        "  <testcase name=\"{fname}\" classname=\"lumen.test\" time=\"{:.3}\">",
                        r.duration_ms / 1000.0
                    );
                    println!("    <failure message=\"{}\" />", esc_xml(err));
                    println!("  </testcase>");
                } else {
                    println!(
                        "  <testcase name=\"{fname}\" classname=\"lumen.test\" time=\"{:.3}\" />",
                        r.duration_ms / 1000.0
                    );
                }
            }
            println!("</testsuite>");
        }
        _ => {
            for r in &results {
                if r.ok {
                    println!("running {}", r.file);
                    if !r.backends_ok.is_empty() && all_backends {
                        println!("  ok   backends: {}", r.backends_ok.join(", "));
                    }
                } else {
                    eprintln!(
                        "FAIL {}: {}",
                        r.file,
                        r.error.as_deref().unwrap_or("unknown error")
                    );
                }
            }
            println!(
                "\ntest result: {}. {} file(s) passed; {} failed ({:.2?})",
                if failed_files == 0 { "ok" } else { "FAILED" },
                passed_files,
                failed_files,
                elapsed
            );
        }
    }

    if failed_files > 0 {
        std::process::exit(1);
    }
}

pub fn run_bench(args: &[String]) {
    let mut target: Option<String> = None;
    let mut filter: Option<String> = None;
    let mut iters: usize = 50;
    let mut warmup: usize = 5;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--filter" => {
                filter = args.get(i + 1).cloned();
                i += 1;
            }
            a if a.starts_with("--filter=") => {
                filter = a.strip_prefix("--filter=").map(String::from);
            }
            "--iters" => {
                if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                    iters = v.max(1);
                }
                i += 1;
            }
            "--warmup" => {
                if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                    warmup = v;
                }
                i += 1;
            }
            a if !a.starts_with('-') => target = Some(a.to_string()),
            other => crate::fatal(&format!("unknown `lumen bench` flag '{other}'")),
        }
        i += 1;
    }

    let root = Path::new(target.as_deref().unwrap_or("."));
    let files = discover_bench_files(root);
    if files.is_empty() {
        crate::fatal(&format!(
            "no benchmark files (*_bench.lm / bench_*.lm) found under {}",
            root.display()
        ));
    }

    let mut total_benches = 0usize;
    for path in files {
        let src = match lumenc::file_lookup::read_text(&path) {
            Ok(s) => s,
            Err(e) => crate::fatal(&format!("cannot read {}: {e}", path.display())),
        };
        let parsed = match lumenc::parse_program(&src) {
            Ok(p) => p,
            Err(e) => crate::fatal(&format!("parse error in {}: {e}", path.display())),
        };
        let mut benches: Vec<String> = parsed
            .iter()
            .filter_map(|it| match it {
                ast::Item::Fn(f) if f.has_attr("bench") => Some(f.name.clone()),
                _ => None,
            })
            .collect();
        if benches.is_empty() {
            benches = parsed
                .iter()
                .filter_map(|it| match it {
                    ast::Item::Fn(f) if f.name.starts_with("bench_") => Some(f.name.clone()),
                    _ => None,
                })
                .collect();
        }
        if let Some(pat) = &filter {
            benches.retain(|n| n.contains(pat.as_str()));
        }
        if benches.is_empty() {
            continue;
        }
        println!("benchmarking {}", path.display());
        let base_dir = entry_dir_of(&path);
        for name in benches {
            total_benches += 1;
            let make_harness = |count: usize| -> String {
                let mut h = src.clone();
                if !h.ends_with('\n') {
                    h.push('\n');
                }
                h.push_str(&format!(
                    "\nfn main():\n    mut __k = 0\n    while __k < {count}:\n        {name}()\n        __k += 1\n"
                ));
                h
            };
            if warmup > 0 {
                let w_prog = lumenc::compile(&make_harness(warmup), &base_dir, true)
                    .unwrap_or_else(|e| crate::fatal(&format!("bench compile error: {e}")));
                let mut it = interp::Interp::new();
                if let Err(e) = it.run(&w_prog) {
                    crate::fatal(&format!("bench warmup error in {name}: {e}"));
                }
            }
            let r_prog = lumenc::compile(&make_harness(iters), &base_dir, true)
                .unwrap_or_else(|e| crate::fatal(&format!("bench compile error: {e}")));
            let mut it = interp::Interp::new();
            let t0 = Instant::now();
            if let Err(e) = it.run(&r_prog) {
                crate::fatal(&format!("bench runtime error in {name}: {e}"));
            }
            let dt = t0.elapsed().as_nanos();
            let per = dt / (iters as u128);
            let ops = 1_000_000_000u128.checked_div(per).unwrap_or(0);
            println!("  bench {name}: {per} ns/iter ({ops} ops/s, {iters} iters)");
        }
    }
    if total_benches == 0 {
        crate::fatal("no `@bench` or `bench_*` functions found");
    }
}

fn collect_stmt_lines(stmts: &[ast::Stmt], lines: &mut BTreeSet<u32>) {
    for s in stmts {
        match s {
            ast::Stmt::SrcLine(n) if *n > 0 => {
                lines.insert(*n);
            }
            ast::Stmt::If {
                then,
                elifs,
                els,
                ..
            } => {
                collect_stmt_lines(then, lines);
                for (_, eb) in elifs {
                    collect_stmt_lines(eb, lines);
                }
                if let Some(eb) = els {
                    collect_stmt_lines(eb, lines);
                }
            }
            ast::Stmt::While { body, .. } | ast::Stmt::For { body, .. } => {
                collect_stmt_lines(body, lines);
            }
            ast::Stmt::Try {
                body,
                catch_body,
                ..
            } => {
                collect_stmt_lines(body, lines);
                collect_stmt_lines(catch_body, lines);
            }
            ast::Stmt::Unsafe(b) | ast::Stmt::Defer(b) | ast::Stmt::ErrDefer(b) => {
                collect_stmt_lines(b, lines);
            }
            _ => {}
        }
    }
}

pub fn run_cov(args: &[String]) {
    let mut file: Option<String> = None;
    let mut format = "text".to_string();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--format" => {
                if let Some(v) = args.get(i + 1) {
                    format = v.to_ascii_lowercase();
                }
                i += 1;
            }
            a if a.starts_with("--format=") => {
                format = a["--format=".len()..].to_ascii_lowercase();
            }
            a if !a.starts_with('-') => file = Some(a.to_string()),
            other => crate::fatal(&format!("unknown `lumen cov` flag '{other}'")),
        }
        i += 1;
    }
    let file = file.unwrap_or_else(|| crate::fatal("usage: lumen cov <file.lm> [--format text|json]"));
    let src = lumenc::file_lookup::read_text(Path::new(&file))
        .unwrap_or_else(|e| crate::fatal(&format!("cannot read {file}: {e}")));
    let parsed = lumenc::parse_program(&src)
        .unwrap_or_else(|e| crate::fatal_pretty("parse", &e.to_string(), &src));
    let mut total_lines = BTreeSet::new();
    for item in &parsed {
        match item {
            ast::Item::Fn(f) => collect_stmt_lines(&f.body, &mut total_lines),
            ast::Item::Struct(s) => {
                for m in &s.methods {
                    collect_stmt_lines(&m.body, &mut total_lines);
                }
            }
            ast::Item::Stmt(st) => collect_stmt_lines(std::slice::from_ref(st), &mut total_lines),
            _ => {}
        }
    }
    let base_dir = entry_dir_of(Path::new(&file));
    let prog = lumenc::compile(&src, &base_dir, false)
        .unwrap_or_else(|e| crate::fatal_pretty("compile", &e.to_string(), &src));
    let mut it = interp::Interp::new();
    it.enable_line_coverage();
    if let Err(e) = it.run(&prog) {
        crate::fatal(&format!("coverage runtime error: {e}"));
    }
    let hit = it.take_covered_lines();
    let covered: Vec<u32> = total_lines.iter().copied().filter(|l| hit.contains(l)).collect();
    let uncovered: Vec<u32> = total_lines.iter().copied().filter(|l| !hit.contains(l)).collect();
    let pct = if total_lines.is_empty() {
        100.0
    } else {
        (covered.len() as f64) * 100.0 / (total_lines.len() as f64)
    };
    if format == "json" {
        println!(
            "{{\"file\":\"{}\",\"covered\":{},\"total\":{},\"percent\":{pct:.2},\"covered_lines\":{covered:?},\"uncovered_lines\":{uncovered:?}}}",
            esc_json(&file),
            covered.len(),
            total_lines.len()
        );
    } else {
        println!(
            "coverage {file}: {}/{} lines ({pct:.1}%)",
            covered.len(),
            total_lines.len()
        );
        if !uncovered.is_empty() {
            println!("  uncovered lines: {uncovered:?}");
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LintWarning {
    pub code: &'static str,
    pub file: String,
    pub line: usize,
    pub message: String,
}

fn collect_expr_idents(e: &ast::Expr, out: &mut HashSet<String>) {
    match e {
        ast::Expr::Ident(n) => {
            out.insert(n.clone());
        }
        ast::Expr::Binary { lhs, rhs, .. } | ast::Expr::Range { lo: lhs, hi: rhs } => {
            collect_expr_idents(lhs, out);
            collect_expr_idents(rhs, out);
        }
        ast::Expr::Unary { expr, .. }
        | ast::Expr::Await(expr)
        | ast::Expr::Deref(expr)
        | ast::Expr::AddrOf(expr)
        | ast::Expr::Cast { expr, .. } => collect_expr_idents(expr, out),
        ast::Expr::IfElse { cond, then, els } => {
            collect_expr_idents(cond, out);
            collect_expr_idents(then, out);
            collect_expr_idents(els, out);
        }
        ast::Expr::TypeApp { callee, .. } => collect_expr_idents(callee, out),
        ast::Expr::Call { callee, args } => {
            collect_expr_idents(callee, out);
            for a in args {
                collect_expr_idents(a, out);
            }
        }
        ast::Expr::NamedCall { callee, args } => {
            collect_expr_idents(callee, out);
            for (_, v) in args {
                collect_expr_idents(v, out);
            }
        }
        ast::Expr::Field { obj, .. } => collect_expr_idents(obj, out),
        ast::Expr::Method { obj, args, .. } => {
            collect_expr_idents(obj, out);
            for a in args {
                collect_expr_idents(a, out);
            }
        }
        ast::Expr::Index { obj, index } => {
            collect_expr_idents(obj, out);
            collect_expr_idents(index, out);
        }
        ast::Expr::Slice { obj, lo, hi } => {
            collect_expr_idents(obj, out);
            if let Some(l) = lo {
                collect_expr_idents(l, out);
            }
            if let Some(h) = hi {
                collect_expr_idents(h, out);
            }
        }
        ast::Expr::List(xs) | ast::Expr::InlineAsm { inputs: xs, .. } | ast::Expr::Closure { captures: xs, .. } => {
            for x in xs {
                collect_expr_idents(x, out);
            }
        }
        ast::Expr::Map(pairs) => {
            for (k, v) in pairs {
                collect_expr_idents(k, out);
                collect_expr_idents(v, out);
            }
        }
        ast::Expr::FStr(parts) => {
            for p in parts {
                if let ast::FStrPart::Expr(ex) = p {
                    collect_expr_idents(ex, out);
                }
            }
        }
        ast::Expr::ListComp { elem, var, iter, cond } => {
            collect_expr_idents(iter, out);
            collect_expr_idents(elem, out);
            if let Some(c) = cond {
                collect_expr_idents(c, out);
            }
            out.insert(var.clone());
        }
        ast::Expr::Lambda { body, .. } => {
            let mut m = HashSet::new();
            let mut tmp = Vec::new();
            collect_stmts_usage(body, out, &mut m, &mut tmp, "", 1);
        }
        _ => {}
    }
}

fn collect_stmts_usage(
    stmts: &[ast::Stmt],
    used: &mut HashSet<String>,
    mutated: &mut HashSet<String>,
    declared: &mut Vec<(String, bool, usize)>,
    file: &str,
    mut line: usize,
) -> Vec<LintWarning> {
    let mut warnings = Vec::new();
    let mut terminated = false;
    for s in stmts {
        if let ast::Stmt::SrcLine(n) = s {
            line = *n as usize;
            continue;
        }
        if terminated {
            warnings.push(LintWarning {
                code: "L0002",
                file: file.to_string(),
                line,
                message: "unreachable statement after control-flow exit".into(),
            });
            terminated = false;
        }
        match s {
            ast::Stmt::Let { name, mutable, value, .. } => {
                collect_expr_idents(value, used);
                if name != "_" && !name.starts_with('_') {
                    if declared.iter().any(|(d, _, _)| d == name) {
                        warnings.push(LintWarning {
                            code: "L0003",
                            file: file.to_string(),
                            line,
                            message: format!("variable '{name}' shadows an earlier binding"),
                        });
                    }
                    declared.push((name.clone(), *mutable, line));
                }
            }
            ast::Stmt::Assign { target, value } => {
                collect_expr_idents(value, used);
                if let ast::Expr::Ident(n) = target {
                    mutated.insert(n.clone());
                } else {
                    collect_expr_idents(target, used);
                }
            }
            ast::Stmt::DerefAssign { ptr, value } => {
                collect_expr_idents(ptr, used);
                collect_expr_idents(value, used);
            }
            ast::Stmt::Return(Some(e)) | ast::Stmt::Raise(e) | ast::Stmt::Yield(Some(e)) => {
                collect_expr_idents(e, used);
                if matches!(s, ast::Stmt::Return(_) | ast::Stmt::Raise(_)) {
                    terminated = true;
                }
            }
            ast::Stmt::Return(None) | ast::Stmt::Yield(None) | ast::Stmt::Break | ast::Stmt::Continue => {
                if !matches!(s, ast::Stmt::Yield(None)) {
                    terminated = true;
                }
            }
            ast::Stmt::ExprStmt(e) => collect_expr_idents(e, used),
            ast::Stmt::If { cond, then, elifs, els } => {
                collect_expr_idents(cond, used);
                warnings.extend(collect_stmts_usage(then, used, mutated, declared, file, line));
                for (c, b) in elifs {
                    collect_expr_idents(c, used);
                    warnings.extend(collect_stmts_usage(b, used, mutated, declared, file, line));
                }
                if let Some(eb) = els {
                    warnings.extend(collect_stmts_usage(eb, used, mutated, declared, file, line));
                }
            }
            ast::Stmt::While { cond, body } => {
                collect_expr_idents(cond, used);
                warnings.extend(collect_stmts_usage(body, used, mutated, declared, file, line));
            }
            ast::Stmt::For { var, iter, body } => {
                collect_expr_idents(iter, used);
                let _ = var;
                warnings.extend(collect_stmts_usage(body, used, mutated, declared, file, line));
            }
            ast::Stmt::Try { body, catch_body, .. } => {
                warnings.extend(collect_stmts_usage(body, used, mutated, declared, file, line));
                warnings.extend(collect_stmts_usage(catch_body, used, mutated, declared, file, line));
            }
            ast::Stmt::Unsafe(b) | ast::Stmt::Defer(b) | ast::Stmt::ErrDefer(b) => {
                warnings.extend(collect_stmts_usage(b, used, mutated, declared, file, line));
            }
            ast::Stmt::SrcLine(_) => {}
        }
    }
    warnings
}

pub fn lint_source(file: &str, src: &str) -> Result<Vec<LintWarning>, String> {
    let prog = lumenc::parse_program(src).map_err(|e| e.to_string())?;
    let mut warnings = Vec::new();
    let check_fn = |f: &ast::FnDef, warnings: &mut Vec<LintWarning>| {
        let fn_line = llvmgen::first_src_line(&f.body);
        if f.exported {
            if matches!(f.ret, ast::Type::Unknown) {
                warnings.push(LintWarning {
                    code: "L0005",
                    file: file.to_string(),
                    line: fn_line,
                    message: format!("exported function '{}' should declare an explicit return type", f.name),
                });
            }
            for p in &f.params {
                if matches!(p.ty, ast::Type::Unknown) {
                    warnings.push(LintWarning {
                        code: "L0005",
                        file: file.to_string(),
                        line: fn_line,
                        message: format!("exported function '{}' parameter '{}' needs explicit type", f.name, p.name),
                    });
                }
            }
        }
        let mut used = HashSet::new();
        let mut mutated = HashSet::new();
        let mut declared = Vec::new();
        warnings.extend(collect_stmts_usage(&f.body, &mut used, &mut mutated, &mut declared, file, fn_line));
        for (name, is_mut, line) in declared {
            if !used.contains(&name) && !mutated.contains(&name) {
                warnings.push(LintWarning {
                    code: "L0001",
                    file: file.to_string(),
                    line,
                    message: format!("unused local variable '{name}'"),
                });
            } else if is_mut && !mutated.contains(&name) {
                warnings.push(LintWarning {
                    code: "L0004",
                    file: file.to_string(),
                    line,
                    message: format!("variable '{name}' declared `mut` but never mutated"),
                });
            }
        }
    };
    for item in &prog {
        match item {
            ast::Item::Fn(f) => check_fn(f, &mut warnings),
            ast::Item::Struct(s) => {
                for m in &s.methods {
                    check_fn(m, &mut warnings);
                }
            }
            _ => {}
        }
    }
    warnings.extend(lumenc::unread_names::of_program(&prog).into_iter().map(|w| LintWarning {
        code: "L0006",
        file: file.to_string(),
        line: w.line,
        message: w.message,
    }));
    Ok(warnings)
}

pub fn run_lint(args: &[String]) {
    let mut paths: Vec<String> = Vec::new();
    let mut format = "text".to_string();
    let mut deny = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--format" => {
                if let Some(v) = args.get(i + 1) {
                    format = v.to_ascii_lowercase();
                }
                i += 1;
            }
            a if a.starts_with("--format=") => {
                format = a["--format=".len()..].to_ascii_lowercase();
            }
            "--deny-warnings" => deny = true,
            a if !a.starts_with('-') => paths.push(a.to_string()),
            other => crate::fatal(&format!("unknown `lumen lint` flag '{other}'")),
        }
        i += 1;
    }
    if paths.is_empty() {
        paths.push(".".into());
    }
    let mut files = Vec::new();
    for p in paths {
        walk_lm_files(Path::new(&p), None, &mut files);
    }
    files.sort();
    files.dedup();
    let mut all_warnings = Vec::new();
    for f in &files {
        let src = lumenc::file_lookup::read_text(f)
            .unwrap_or_else(|e| crate::fatal(&format!("cannot read {}: {e}", f.display())));
        let fstr = f.display().to_string();
        match lint_source(&fstr, &src) {
            Ok(mut ws) => all_warnings.append(&mut ws),
            Err(e) => all_warnings.push(LintWarning {
                code: "L0000",
                file: fstr,
                line: 1,
                message: format!("parse error: {e}"),
            }),
        }
    }
    if format == "json" {
        let items: Vec<String> = all_warnings
            .iter()
            .map(|w| {
                format!(
                    "{{\"code\":\"{}\",\"file\":\"{}\",\"line\":{},\"message\":\"{}\"}}",
                    w.code,
                    esc_json(&w.file),
                    w.line,
                    esc_json(&w.message)
                )
            })
            .collect();
        println!("[{}]", items.join(","));
    } else {
        for w in &all_warnings {
            println!("warning[{}] {}:{}: {}", w.code, w.file, w.line, w.message);
        }
        println!(
            "lint: checked {} file(s), {} warning(s)",
            files.len(),
            all_warnings.len()
        );
    }
    if deny && !all_warnings.is_empty() {
        std::process::exit(1);
    }
}

pub fn run_watch(args: &[String]) {
    let mut file: Option<String> = None;
    let mut subcmd = "check".to_string();
    let mut once = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--cmd" => {
                if let Some(v) = args.get(i + 1) {
                    subcmd = v.clone();
                }
                i += 1;
            }
            a if a.starts_with("--cmd=") => {
                subcmd = a["--cmd=".len()..].to_string();
            }
            "--once" => once = true,
            a if !a.starts_with('-') => file = Some(a.to_string()),
            other => crate::fatal(&format!("unknown `lumen watch` flag '{other}'")),
        }
        i += 1;
    }
    let file = file.unwrap_or_else(|| crate::fatal("usage: lumen watch <file.lm> [--cmd check|run|test|build] [--once]"));
    let self_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("lumen"));
    let watch_dir = entry_dir_of(Path::new(&file));

    let snapshot = || -> BTreeMap<PathBuf, SystemTime> {
        let mut list = Vec::new();
        walk_lm_files(&watch_dir, None, &mut list);
        let fp = PathBuf::from(&file);
        if fp.is_file() && !list.contains(&fp) {
            list.push(fp);
        }
        let mut map = BTreeMap::new();
        for p in list {
            if let Ok(md) = std::fs::metadata(&p) {
                if let Ok(mt) = md.modified() {
                    map.insert(p, mt);
                }
            }
        }
        map
    };

    let run_once = || -> i32 {
        println!("[watch] running `lumen {subcmd} {file}`");
        let st = Command::new(&self_exe).args([&subcmd, &file]).status();
        match st {
            Ok(s) => s.code().unwrap_or(1),
            Err(e) => {
                eprintln!("[watch] spawn failed: {e}");
                1
            }
        }
    };

    let code = run_once();
    if once {
        if code != 0 {
            std::process::exit(code);
        }
        return;
    }
    let mut prev = snapshot();
    loop {
        std::thread::sleep(Duration::from_millis(350));
        let cur = snapshot();
        if cur != prev {
            prev = cur;
            let _ = run_once();
        }
    }
}

pub fn run_clean() {
    let mut removed = 0usize;
    for dir in ["target", ".lumen_cache"] {
        let p = Path::new(dir);
        if p.exists() && std::fs::remove_dir_all(p).is_ok() {
            println!("removed {dir}/");
            removed += 1;
        }
    }
    if let Ok(rd) = std::fs::read_dir(".") {
        for ent in rd.filter_map(|e| e.ok()) {
            let p = ent.path();
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let is_temp = name.ends_with(".ll")
                || name.ends_with(".s")
                || name.ends_with("_rt.c")
                || name.ends_with("_icon.o")
                || name.ends_with("_icon.rc")
                || name.starts_with(".lumen_test_tmp");
            if is_temp && p.is_file() && std::fs::remove_file(&p).is_ok() {
                println!("removed {name}");
                removed += 1;
            }
        }
    }
    println!("clean: removed {removed} build artifact(s)");
}

/// What a part of a program leaves open at its end.
#[derive(PartialEq)]
enum Open {
    Nothing,
    Bracket,
    /// A string between three quotes.
    LongString,
}

fn open_at_end(buf: &str) -> Open {
    let mut depth = 0i32;
    let mut rest = buf;
    while let Some(ch) = rest.chars().next() {
        rest = &rest[ch.len_utf8()..];
        match ch {
            '#' => rest = rest.find('\n').map_or("", |end| &rest[end..]),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '"' | '\'' => {
                let two = [ch, ch].iter().collect::<String>();
                let is_long = rest.starts_with(&two);
                let end = if is_long { format!("{ch}{two}") } else { ch.to_string() };
                if is_long {
                    rest = &rest[2..];
                }
                loop {
                    if let Some(after) = rest.strip_prefix(end.as_str()) {
                        rest = after;
                        break;
                    }
                    let mut chars = rest.chars();
                    match chars.next() {
                        None if is_long => return Open::LongString,
                        None => break,
                        // The end of the line ends a short string that lacks its quote.
                        Some('\n') if !is_long => break,
                        Some('\\') => drop(chars.next()),
                        Some(_) => {}
                    }
                    rest = chars.as_str();
                }
            }
            _ => {}
        }
    }
    if depth > 0 {
        Open::Bracket
    } else {
        Open::Nothing
    }
}

/// Whether the REPL asks for another line before it runs `buf`.
pub fn needs_more_input(buf: &str) -> bool {
    let trimmed = buf.trim_end();
    if trimmed.ends_with(':') || trimmed.ends_with('\\') || open_at_end(buf) != Open::Nothing {
        return true;
    }
    let first_word = |line: &str| line.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("").to_string();
    // `@nogc` stands above its function, and a `try` needs a `catch`.
    let is_attribute = trimmed.lines().last().is_some_and(|l| l.starts_with('@') && !l.contains(" fn ") && !l.contains(" struct "));
    let mut words = trimmed.lines().map(first_word);
    let starts_try = trimmed.lines().next().map(first_word).as_deref() == Some("try");
    is_attribute || starts_try && !words.any(|w| w == "catch" || w == "finally")
}

fn value_type_label(v: &interp::Value) -> String {
    match v {
        interp::Value::Int(_) => "int".into(),
        interp::Value::Float(_) => "float".into(),
        interp::Value::Bool(_) => "bool".into(),
        interp::Value::Str(_) => "str".into(),
        interp::Value::Nil => "nil".into(),
        interp::Value::List(rc) => format!("list[len={}]", rc.borrow().len()),
        interp::Value::Map(rc) => format!("map[len={}]", rc.borrow().pairs().len()),
        interp::Value::Struct { name, .. } => name.to_string(),
        interp::Value::Func(f, _) => format!("fn({})", f.name),
        interp::Value::CBuf(_) => "cbuf".into(),
    }
}

fn history_file_path() -> PathBuf {
    if let Ok(p) = std::env::var("LUMEN_HISTORY") {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(h) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        return PathBuf::from(h).join(".lumen_history");
    }
    PathBuf::from(".lumen_history")
}

pub fn repl_completions(prefix: &str, env: &HashMap<String, interp::Value>) -> Vec<String> {
    let mut matches = BTreeSet::new();
    for kw in [
        "let", "mut", "fn", "if", "elif", "else", "for", "in", "while", "return", "match", "case",
        "struct", "enum", "trait", "impl", "import", "from", "as", "const", "async", "await",
        "yield", "try", "catch", "raise", "true", "false", "nil", "and", "or", "not",
    ] {
        if kw.starts_with(prefix) {
            matches.insert(kw.to_string());
        }
    }
    if let Some((mod_name, mem_pref)) = prefix.split_once('.') {
        for mf in builtins::MODULE_FUNCS {
            if mf.module == mod_name && mf.name.starts_with(mem_pref) {
                matches.insert(format!("{mod_name}.{}", mf.name));
            }
        }
    } else {
        for mf in builtins::MODULE_FUNCS {
            if mf.module.starts_with(prefix) {
                matches.insert(mf.module.to_string());
            }
        }
    }
    for k in env.keys() {
        let k = lumenc::imports::source_name(k);
        if k.starts_with(prefix) {
            matches.insert(k.to_string());
        }
    }
    matches.into_iter().collect()
}

pub fn run_repl_v2() {
    let session = std::thread::Builder::new().stack_size(lumenc::check::COMPILER_STACK).spawn(repl_session);
    if let Err(panic) = session.expect("a thread for the session").join() {
        std::panic::resume_unwind(panic);
    }
}

fn repl_session() {
    use std::io::{self, Write};

    println!(
        "Lumen {} REPL v2 - type :help for commands, :quit to exit",
        env!("CARGO_PKG_VERSION")
    );
    // Functions given to C live as long as the session.
    #[cfg(any(windows, unix))]
    let _engine = lumenc::ffi_callbacks::enter_engine();
    let mut interp = interp::Interp::new();
    let mut env: HashMap<String, interp::Value> = HashMap::new();
    let mut lifter = lumenc::lift::ReplLifter::default();
    let hist_path = history_file_path();
    let mut history: Vec<String> = std::fs::read_to_string(&hist_path)
        .map(|s| s.lines().filter(|l| !l.is_empty()).map(String::from).collect())
        .unwrap_or_default();
    let stdin = io::stdin();

    loop {
        print!("lumen> ");
        let _ = io::stdout().flush();
        let mut line = String::new();
        if stdin.read_line(&mut line).unwrap_or(0) == 0 {
            println!();
            break;
        }
        let trimmed_cmd = line.trim();
        match trimmed_cmd {
            "" => continue,
            ":quit" | ":q" | "exit" => break,
            ":help" | ":h" => {
                println!(":quit/:q          exit REPL");
                println!(":help/:h          show this help");
                println!(":env              list active variables");
                println!(":clear            reset session state");
                println!(":history          print command history");
                println!(":type <expr>      evaluate/infer expression type");
                println!(":ast <code...>    print parsed AST");
                println!(":load <file.lm>   load and execute a file into session");
                println!(":complete <pref>  list keyword/stdlib/env completions");
                continue;
            }
            ":clear" => {
                interp = interp::Interp::new();
                lumenc::cycles::release_unreachable();
                env.clear();
                lifter = lumenc::lift::ReplLifter::default();
                println!("session cleared.");
                continue;
            }
            ":history" => {
                for (i, h) in history.iter().enumerate() {
                    println!("  {:>3}  {h}", i + 1);
                }
                continue;
            }
            ":env" => {
                let mut keys: Vec<_> = env.keys().cloned().collect();
                keys.sort();
                if keys.is_empty() {
                    println!("(empty environment)");
                } else {
                    for k in keys {
                        if let Some(v) = env.get(&k) {
                            let name = lumenc::imports::source_name(&k);
                            println!("  {name}: {} = {v}", value_type_label(v));
                        }
                    }
                }
                continue;
            }
            _ => {}
        }

        if let Some(pref) = trimmed_cmd.strip_prefix(":complete") {
            let comps = repl_completions(pref.trim(), &env);
            if comps.is_empty() {
                println!("(no completions)");
            } else {
                println!("{}", comps.join("  "));
            }
            continue;
        }
        if let Some(arg) = trimmed_cmd.strip_prefix(":ast ") {
            match lumenc::parse_program(arg) {
                Ok(p) => println!("{p:#?}"),
                Err(e) => eprintln!("{e}"),
            }
            continue;
        }
        if let Some(arg) = trimmed_cmd.strip_prefix(":type ") {
            match lumenc::compile_repl_submission(
                arg,
                Path::new("."),
                env.keys().cloned().collect(),
                &mut lifter,
            ) {
                Ok(prog) => {
                    let stmts = interp.register_decls(&prog).unwrap_or_else(|e| {
                        eprintln!("type eval error: {e}");
                        Vec::new()
                    });
                    let mut last_ty = Some("nil".to_string());
                    for s in &stmts {
                        match interp.repl_exec(s, &mut env) {
                            Ok(Some(v)) => last_ty = Some(value_type_label(&v)),
                            Ok(None) => {}
                            Err(e) => {
                                eprintln!("type eval error: {e}");
                                last_ty = None;
                                break;
                            }
                        }
                    }
                    if let Some(t) = last_ty {
                        println!("{t}");
                    }
                }
                Err(e) => eprintln!("{e}"),
            }
            continue;
        }

        let source_to_run = if let Some(path) = trimmed_cmd.strip_prefix(":load ") {
            let path = path.trim();
            match std::fs::read_to_string(path) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("cannot load {path}: {e}");
                    continue;
                }
            }
        } else {
            let mut buf = line.clone();
            if needs_more_input(&buf) {
                loop {
                    print!("  ... ");
                    let _ = io::stdout().flush();
                    let mut cont = String::new();
                    let is_end = stdin.read_line(&mut cont).unwrap_or(0) == 0;
                    if is_end || cont.trim().is_empty() && open_at_end(&buf) != Open::LongString {
                        break;
                    }
                    buf.push_str(&cont);
                    if !needs_more_input(&buf) && !cont.starts_with([' ', '\t']) {
                        break;
                    }
                }
            }
            buf
        };

        let single_line = source_to_run.trim().replace('\n', "; ");
        if !single_line.is_empty() {
            history.push(single_line);
            if history.len() > 500 {
                history.drain(..history.len() - 500);
            }
            let _ = std::fs::write(&hist_path, format!("{}\n", history.join("\n")));
        }

        let base = if let Some(p) = trimmed_cmd.strip_prefix(":load ") {
            entry_dir_of(Path::new(p.trim()))
        } else {
            PathBuf::from(".")
        };
        let prog = match lumenc::compile_repl_submission(
            &source_to_run,
            &base,
            env.keys().cloned().collect(),
            &mut lifter,
        ) {
            Ok(p) => p,
            Err(e) => {
                let (kind, message) = lumenc::check::kind_and_message(&e);
                let message = lumenc::imports::demangle_message(&lumenc::srcmap::readable(message));
                eprintln!("{kind} error: {message}");
                continue;
            }
        };
        let stmts = interp.register_decls(&prog).unwrap_or_else(|e| {
            eprintln!("runtime error: {}", lumenc::srcmap::readable(&e));
            Vec::new()
        });
        for s in &stmts {
            match interp.repl_exec(s, &mut env) {
                Ok(Some(v)) if !matches!(v, interp::Value::Nil) => println!("{v}"),
                Ok(_) => {}
                Err(e) => {
                    eprintln!("runtime error: {}", lumenc::imports::demangle_message(&lumenc::srcmap::readable(&e)));
                    lifter.session.forget_values();
                    break;
                }
            }
        }
    }
    println!("bye.");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repl_multiline_and_completions() {
        assert!(needs_more_input("if true:\n"));
        assert!(needs_more_input("let x = foo(1,"));
        assert!(needs_more_input("let arr = [1, 2"));
        assert!(!needs_more_input("let x = 1 + 2\n"));
        let mut env = HashMap::new();
        env.insert("my_var".into(), interp::Value::Int(42));
        let comps = repl_completions("my_", &env);
        assert_eq!(comps, vec!["my_var".to_string()]);
        let math_comps = repl_completions("math.sq", &env);
        assert!(math_comps.iter().any(|c| c == "math.sqrt"));
    }

    #[test]
    fn lint_catches_unused_mut_shadow_and_unreachable() {
        let src = "export fn api(x):\n    let unused = 1\n    mut not_mut = 2\n    print(not_mut)\n    let y = 2\n    let y = 3\n    return y\n    print(y)\n";
        let ws = lint_source("t.lm", src).unwrap();
        assert!(ws.iter().any(|w| w.code == "L0005"));
        assert!(ws.iter().any(|w| w.code == "L0001" && w.message.contains("unused")));
        assert!(ws.iter().any(|w| w.code == "L0004" && w.message.contains("not_mut")));
        assert!(ws.iter().any(|w| w.code == "L0003" && w.message.contains("'y'")));
        assert!(ws.iter().any(|w| w.code == "L0002"));
    }

    #[test]
    fn test_harness_handles_ignore_should_panic_and_assert_eq() {
        let src = "@test\nfn t_ok():\n    assert_eq(1 + 1, 2)\n\n@test\n@ignore\nfn t_skip():\n    assert(false)\n\n@test\n@should_panic\nfn t_boom():\n    raise \"boom\"\n";
        let parsed = lumenc::parse_program(src).unwrap();
        let cases = vec![
            TestCaseInfo { name: "t_ok".into(), ignored: false, should_panic: false },
            TestCaseInfo { name: "t_skip".into(), ignored: true, should_panic: false },
            TestCaseInfo { name: "t_boom".into(), ignored: false, should_panic: true },
        ];
        let (harness, skipped) = build_test_harness_source_v2(src, &parsed, &cases, false);
        assert_eq!(skipped, 1);
        assert!(harness.contains("fn assert_eq("));
        assert!(harness.contains("skip t_skip"));
        let prog = lumenc::compile(&harness, Path::new("."), true).unwrap();
        let mut it = interp::Interp::new();
        it.run(&prog).unwrap();
    }
}
