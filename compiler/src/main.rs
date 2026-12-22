//! The `lumen` CLI. Parses subcommands (run, build, check, emit, repl, new,
//! tokens, ast, ...) and drives the pipeline: compile the source, then either
//! interpret it or hand the generated asm + bundled C runtime to gcc to make a
//! native .exe. Also handles project scaffolding and the --icon resource path.
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

mod cli_tools;

use lumenc::exports::ExportPlan;
use lumenc::{ast, codegen, interp, lexer, CompileError};

static MESSAGE_FORMAT_JSON: AtomicBool = AtomicBool::new(false);
static CURRENT_FILE: OnceLock<Mutex<String>> = OnceLock::new();

fn set_current_file(f: &str) {
    let lock = CURRENT_FILE.get_or_init(|| Mutex::new(String::new()));
    if let Ok(mut g) = lock.lock() {
        *g = f.to_string();
    }
    lumenc::srcmap::set_entry(f);
}

fn current_file() -> String {
    CURRENT_FILE
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

// The C runtime is baked into the binary at compile time; `build` writes it out
// next to the generated asm so gcc can compile and link both together.
const LUMEN_RUNTIME: &str = include_str!("../runtime/lumen_rt.c");

/// Marker returned by the run thread when the program must run natively.
const NATIVE_RUN: &str = "\u{0}lumen-native-run";

/// True when the program imports `thread` and calls `spawn`: OS threads need
/// the native runtime, which the interpreter and VM cannot provide.
fn program_spawns_threads(prog: &ast::Program) -> bool {
    let imports_thread = prog
        .iter()
        .any(|it| matches!(it, ast::Item::Import(d) if d.module == "thread"));
    imports_thread && format!("{prog:?}").contains("\"spawn\"")
}

/// Libraries named by `extern ... from "<lib>"` that exist beside the
/// program only as static archives (`lib<lib>.a`, `<lib>.a`, `<lib>.lib`
/// with no `<lib>.dll`). The interpreter and VM load libraries
/// dynamically, so `lumen run` builds such a program natively and links
/// them. Returns `(directory, library)` pairs.
fn static_only_libs(prog: &ast::Program, base_dir: &std::path::Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for it in prog {
        let ast::Item::ExternBlock(b) = it else { continue };
        let lib = b.lib.trim_end_matches(".dll").trim_end_matches(".so");
        if lib.is_empty() || lib.contains('/') || lib.contains('\\') || out.iter().any(|(_, l)| l == lib) {
            continue;
        }
        let has = |n: String| base_dir.join(n).is_file();
        let dynamic = has(format!("{lib}.dll")) || has(format!("lib{lib}.dll")) || has(format!("lib{lib}.so"));
        let archive = has(format!("lib{lib}.a")) || has(format!("{lib}.a")) || has(format!("{lib}.lib"));
        if archive && !dynamic {
            out.push((base_dir.to_string_lossy().into_owned(), lib.to_string()));
        }
    }
    out
}

/// Extra `lumen build` arguments and the reason for a native run, set by the
/// run thread before it returns NATIVE_RUN.
static NATIVE_RUN_PLAN: OnceLock<(Vec<String>, String)> = OnceLock::new();

/// `lumen run` for a program that starts threads: build it with the LLVM
/// backend into a temporary executable, run that with the program's
/// arguments (those after the source file, minus engine flags), and exit
/// with its status.
fn run_native_build(file: &str, args: &[String]) -> ! {
    let exe_self = std::env::current_exe().unwrap_or_else(|e| fatal(&format!("cannot find lumen: {e}")));
    let dir = std::env::temp_dir().join(format!("lumen-run-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let stem = std::path::Path::new(file)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "program".into());
    let exe = dir.join(if cfg!(windows) { format!("{stem}.exe") } else { stem });
    let (extra, reason) = NATIVE_RUN_PLAN
        .get()
        .cloned()
        .unwrap_or_else(|| (Vec::new(), "uses thread.spawn".to_string()));
    let built = Command::new(&exe_self)
        .args(["build", file, "-o"])
        .arg(&exe)
        .args(&extra)
        .env(lumenc::srcmap::FULL_PATHS_VAR, "1")
        .output()
        .unwrap_or_else(|e| fatal(&format!("cannot start lumen build: {e}")));
    if !built.status.success() {
        let _ = std::fs::remove_dir_all(&dir);
        eprint!("{}", String::from_utf8_lossy(&built.stdout));
        eprint!("{}", String::from_utf8_lossy(&built.stderr));
        fatal(&format!("error: this program {reason}, so `lumen run` executes it as a native build, and the build failed (see above)"));
    }
    let prog_args = runtime_program_args(args);
    let status = Command::new(&exe).args(&prog_args).status();
    let _ = std::fs::remove_dir_all(&dir);
    match status {
        Ok(st) => std::process::exit(st.code().unwrap_or(1)),
        Err(e) => fatal(&format!("cannot run native build: {e}")),
    }
}

fn runtime_program_args(args: &[String]) -> Vec<&String> {
    let mut out = Vec::new();
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--vm" | "--interp" | "--allow-fallback" => i += 1,
            "--engine" => i = (i + 2).min(args.len()),
            value if value.starts_with("--engine=") => i += 1,
            _ => {
                out.push(&args[i]);
                i += 1;
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RunEngineOptions {
    use_vm: bool,
    allow_fallback: bool,
}

fn parse_run_engine_options(args: &[String], default_vm: bool) -> Result<RunEngineOptions, String> {
    let mut engine = None;
    let mut force_vm = false;
    let mut force_interp = false;
    let mut allow_fallback = false;
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--vm" => force_vm = true,
            "--interp" => force_interp = true,
            "--allow-fallback" => allow_fallback = true,
            "--engine" => {
                let value = args.get(i + 1).ok_or_else(|| {
                    "error: --engine needs 'vm' or 'interp'".to_string()
                })?;
                engine = Some(value.as_str());
                i += 1;
            }
            value if value.starts_with("--engine=") => {
                engine = Some(&value[9..]);
            }
            _ => {}
        }
        i += 1;
    }
    if force_vm && force_interp {
        return Err("error: --vm and --interp cannot be used together".into());
    }
    let engine_vm = match engine {
        Some("vm") => Some(true),
        Some("interp") => Some(false),
        Some(other) => {
            return Err(format!(
                "error: unknown run engine '{other}' (expected 'vm' or 'interp')"
            ))
        }
        None => None,
    };
    if (engine_vm == Some(false) && force_vm) || (engine_vm == Some(true) && force_interp) {
        return Err("error: --engine conflicts with --vm or --interp".into());
    }
    let use_vm = engine_vm.unwrap_or({
        if force_vm {
            true
        } else if force_interp {
            false
        } else {
            default_vm
        }
    });
    if allow_fallback && !use_vm {
        return Err("error: --allow-fallback requires the VM engine".into());
    }
    Ok(RunEngineOptions {
        use_vm,
        allow_fallback,
    })
}

fn vm_fallback_notice(reason: &str) -> String {
    format!(
        "lumen: VM cannot run this program ({reason}); running it with the tree-walking interpreter because --allow-fallback was specified"
    )
}

fn main() {
    let raw_args: Vec<String> = std::env::args().collect();
    let mut args: Vec<String> = Vec::with_capacity(raw_args.len());
    let mut i = 0;
    while i < raw_args.len() {
        if raw_args[i] == "--message-format" {
            if let Some(fmt) = raw_args.get(i + 1) {
                if fmt.eq_ignore_ascii_case("json") {
                    MESSAGE_FORMAT_JSON.store(true, Ordering::Relaxed);
                }
                i += 2;
                continue;
            }
        } else if let Some(fmt) = raw_args[i].strip_prefix("--message-format=") {
            if fmt.eq_ignore_ascii_case("json") {
                MESSAGE_FORMAT_JSON.store(true, Ordering::Relaxed);
            }
            i += 1;
            continue;
        }
        args.push(raw_args[i].clone());
        i += 1;
    }
    if args.len() < 2 {
        print_usage();
        std::process::exit(2);
    }

    match args[1].as_str() {
        "repl" => return cli_tools::run_repl_v2(),
        "bench" => return cli_tools::run_bench(&args[2..]),
        "cov" => return cli_tools::run_cov(&args[2..]),
        "lint" => return cli_tools::run_lint(&args[2..]),
        "watch" => return cli_tools::run_watch(&args[2..]),
        "clean" => return cli_tools::run_clean(),
        "version" | "--version" | "-V" => {
            println!("Lumen {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        "help" | "--help" | "-h" => return print_usage(),

        "doctor" => return run_doctor(&args),

        "new" => {
            let mut is_lib = false;
            let mut template: Option<String> = None;
            let mut name: Option<&str> = None;
            let mut it = args.iter().skip(2);
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "--lib" => is_lib = true,
                    "--template" => {
                        template =
                            Some(it.next().cloned().unwrap_or_else(|| {
                                fatal("error: --template needs a template name")
                            }));
                    }
                    value if value.starts_with('-') => {
                        fatal(&format!("error: unknown option for lumen new: {value}"));
                    }
                    value if name.is_none() => name = Some(value),
                    value => fatal(&format!(
                        "error: unexpected argument for lumen new: {value}"
                    )),
                }
            }
            let name = name.unwrap_or_else(|| {
                fatal("usage: lumen new [--lib] [--template <name>] <project-name>")
            });
            if let Some(template) = template {
                if is_lib {
                    fatal("error: --lib cannot be combined with --template");
                }
                if template != "desktop" {
                    fatal(&format!(
                        "error: unknown project template '{template}' (available: desktop)"
                    ));
                }
                return scaffold_desktop(std::path::Path::new(name), name);
            }
            return scaffold(std::path::Path::new(name), name, is_lib);
        }

        "init" => {
            let is_lib = args.iter().skip(2).any(|a| a == "--lib");
            let dir = std::env::current_dir().unwrap_or_else(|_| ".".into());
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "app".into());
            return scaffold(std::path::Path::new("."), &name, is_lib);
        }

        "test" => return cli_tools::run_tests_cmd_v2(&args[2..], LUMEN_RUNTIME),

        "fmt" => {
            return match lumenc::fmt::run_fmt(&args[2..]) {
                Ok(()) => {}
                Err(e) => fatal(&format!("fmt error: {e}")),
            };
        }
        "doc" => {
            return match lumenc::docgen::run_doc(&args[2..]) {
                Ok(()) => {}
                Err(e) => fatal(&format!("doc error: {e}")),
            };
        }
        "bindgen" => {
            return match lumenc::bindgen::run_bindgen(&args[2..]) {
                Ok(()) => {}
                Err(e) => fatal(&format!("bindgen error: {e}")),
            };
        }

        "-c" | "-e" => {
            let code = args.get(2).map(String::as_str).unwrap_or_else(|| {
                fatal("usage: lumen -c \"<source>\"");
            });
            return run_source(code, std::path::Path::new("."));
        }

        // Package manager + venv + self-update. These have their own arg shapes
        // (or none), so handle them before the "needs a file" path below.
        "install" => {
            let pkgs: Vec<String> = args[2..].to_vec();
            return match lumenc::pkg::install(&pkgs) {
                Ok(()) => {}
                Err(e) => fatal(&format!("install error: {e}")),
            };
        }
        "add" => {
            return match lumenc::pkg::add(&args[2..]) {
                Ok(()) => {}
                Err(e) => fatal(&format!("add error: {e}")),
            };
        }
        "remove" | "rm" => {
            return match lumenc::pkg::remove(&args[2..]) {
                Ok(()) => {}
                Err(e) => fatal(&format!("remove error: {e}")),
            };
        }
        "search" => {
            return match lumenc::pkg::search(&args[2..]) {
                Ok(()) => {}
                Err(e) => fatal(&format!("search error: {e}")),
            };
        }
        "publish" => {
            return match lumenc::pkg::publish(&args[2..]) {
                Ok(()) => {}
                Err(e) => fatal(&format!("publish error: {e}")),
            };
        }
        "tree" => {
            return match lumenc::pkg::tree(&args[2..]) {
                Ok(()) => {}
                Err(e) => fatal(&format!("tree error: {e}")),
            };
        }
        "audit" => {
            return match lumenc::pkg::audit(&args[2..]) {
                Ok(()) => {}
                Err(e) => fatal(&format!("audit error: {e}")),
            };
        }
        "outdated" => {
            return match lumenc::pkg::outdated(&args[2..]) {
                Ok(()) => {}
                Err(e) => fatal(&format!("outdated error: {e}")),
            };
        }
        "pkg" => {
            return match lumenc::pkg::pkg_cmd(&args[2..]) {
                Ok(()) => {}
                Err(e) => fatal(&format!("pkg error: {e}")),
            };
        }
        "venv" => {
            let dir = args.get(2).map(String::as_str).unwrap_or("venv");
            return match lumenc::pkg::venv(dir) {
                Ok(()) => {}
                Err(e) => fatal(&format!("venv error: {e}")),
            };
        }
        "update" => {
            return match lumenc::pkg::update() {
                Ok(()) => {}
                Err(e) => fatal(&format!("update error: {e}")),
            };
        }
        _ => {}
    }

    if matches!(
        args.get(1).map(String::as_str),
        Some("run" | "check" | "build" | "emit" | "ast")
    ) {
        if args.get(1).map(String::as_str) == Some("run")
            || args.get(2).is_some_and(|a| a.starts_with('-'))
        {
            let mut k = 2usize;
            let mut found_pos = None;
            while k < args.len() {
                let a = args[k].as_str();
                if matches!(
                    a,
                    "-o" | "--kind"
                        | "--engine"
                        | "--backend"
                        | "--target"
                        | "--icon"
                        | "--cpu"
                        | "--pgo-use"
                        | "--gpu-arch"
                        | "--gpu-backend"
                        | "--mcmodel"
                        | "--boot-proto"
                        | "--link-lib"
                        | "--lib-path"
                        | "--entry"
                        | "-L"
                        | "-l"
                ) {
                    k += 2;
                    continue;
                }
                if !a.starts_with('-') && (a.ends_with(".lm") || found_pos.is_none()) {
                    found_pos = Some(k);
                    if a.ends_with(".lm") {
                        break;
                    }
                }
                k += 1;
            }
            if let Some(pos) = found_pos {
                if pos > 2 && args[2].starts_with('-') {
                    let file_arg = args.remove(pos);
                    args.insert(2, file_arg);
                }
            }
        }
        let missing_file = args
            .get(2)
            .map(|a| a.starts_with('-'))
            .unwrap_or(true);
        if missing_file {
            if let Ok(Some(m)) = lumenc::manifest::Manifest::load(Path::new(".")) {
                let entry = m.entry_rel(Path::new("."));
                if Path::new(&entry).is_file() {
                    args.insert(2, entry);
                }
            }
        }
    }

    if args.len() < 3 {
        print_usage();
        std::process::exit(2);
    }

    let cmd = args[1].as_str();
    let file = &args[2];
    set_current_file(file);
    let src = match std::fs::read_to_string(file) {
        Ok(s) => s,
        Err(e) => fatal(&format!("cannot read {file}: {e}")),
    };

    if cmd == "tokens" {
        match lexer::Lexer::new(&src).tokenize() {
            Ok(toks) => toks.iter().for_each(|t| println!("{:?}", t.tok)),
            Err(e) => fatal(&format!("lex error: {e}")),
        }
        return;
    }

    // `decls`: emit declaration name spans as TSV for tooling (Lumenlance).
    // Format per line: kind<TAB>name<TAB>line<TAB>col<TAB>end_col<TAB>parent
    // Runs pre-compile so it works on a single file without resolving imports.
    if cmd == "decls" {
        match lumenc::parse_spanned(&src) {
            Ok((_, decls)) => {
                for d in &decls {
                    let kind = match d.kind {
                        ast::DeclKind::Fn => "fn",
                        ast::DeclKind::Method => "method",
                        ast::DeclKind::Struct => "struct",
                        ast::DeclKind::Const => "const",
                        ast::DeclKind::Static => "static",
                        ast::DeclKind::Field => "field",
                        ast::DeclKind::Param => "param",
                        ast::DeclKind::Import => "import",
                    };
                    println!(
                        "{}\t{}\t{}\t{}\t{}\t{}",
                        kind,
                        d.name,
                        d.line,
                        d.col,
                        d.end_col,
                        d.parent.as_deref().unwrap_or("")
                    );
                }
            }
            Err(e) => fatal_compile(e, &src),
        }
        return;
    }

    let base_dir = entry_dir(file);
    // One compile front end for every command below; LUMEN_NO_OPT=1 disables the
    // optimizer (handy for debugging or comparing backends).
    let optimize = std::env::var("LUMEN_NO_OPT").as_deref() != Ok("1");

    // `run` compiles ONCE, inside the interpreter thread. The Windows main thread
    // reserves only ~1MB of stack, which deep (non-tail) recursion exhausts
    // before the interpreter's catchable depth limit fires, so the interpreter
    // needs a dedicated large stack; the AST is not Send (Rc<String>), so the
    // compile has to happen on that thread. Compiling on the CLI thread first
    // was pure duplicate work (P3-09).
    if cmd == "run" {
        // The register bytecode VM is the default engine for `run`: it is
        // 1.5-2x faster than the tree-walking interpreter and passes the same
        // test suites with the same output and error reports (PERF-06).
        // `--interp` or LUMEN_VM=0 selects the tree-walking interpreter.
        let engine_options = parse_run_engine_options(
            &args,
            std::env::var("LUMEN_VM").as_deref() != Ok("0"),
        )
        .unwrap_or_else(|e| fatal(&e));
        let use_vm = engine_options.use_vm;
        // VM execution is strict by default. Keep the historical environment
        // switch as an explicit strict override, and make fallback opt-in.
        let vm_strict = std::env::var("LUMEN_VM_STRICT").as_deref() == Ok("1")
            || !engine_options.allow_fallback;
        // Interpreter and VM values are single-threaded (Rc), so a program
        // that starts OS threads is compiled natively and run instead.
        // LUMEN_RUN_NATIVE=0 keeps it in-process (thread.spawn then errors).
        let native_threads = std::env::var("LUMEN_RUN_NATIVE").as_deref() != Ok("0");
        let run_src = src.clone();
        let run_base = base_dir.clone();
        let result = std::thread::Builder::new()
            .stack_size(512 * 1024 * 1024)
            .spawn(move || match lumenc::compile(&run_src, &run_base, optimize) {
                Err(e) => Err(e),
                Ok(prog) => {
                    if native_threads && program_spawns_threads(&prog) {
                        return Ok((Err(NATIVE_RUN.to_string()), 0, Vec::new()));
                    }
                    let archives = static_only_libs(&prog, &run_base);
                    if native_threads && !archives.is_empty() {
                        let mut extra = Vec::new();
                        for (dir, lib) in &archives {
                            extra.extend(["-L".to_string(), dir.clone(), "-l".to_string(), lib.clone()]);
                        }
                        let names: Vec<&str> = archives.iter().map(|(_, l)| l.as_str()).collect();
                        let reason = format!("links the static library '{}'", names.join("', '"));
                        let _ = NATIVE_RUN_PLAN.set((extra, reason));
                        return Ok((Err(NATIVE_RUN.to_string()), 0, Vec::new()));
                    }
                    if use_vm {
                        match lumenc::vm::run_with_diagnostics(&prog) {
                            (Ok(()), _, _) => return Ok((Ok(()), 0, Vec::new())),
                            (Err(ref e), _, _)
                                if !vm_strict && e.starts_with("unsupported in vm:") => {
                                    eprintln!("{}", vm_fallback_notice(e));
                                }
                            (Err(e), line, trace) => return Ok((Err(e), line, trace)),
                        }
                    }
                    let mut it = interp::Interp::new();
                    let r = it.run(&prog);
                    Ok((r, it.current_line(), it.trace()))
                }
            })
            .expect("spawn interp thread")
            .join()
            .expect("interp thread panicked");
        match result {
            Err(e) => fatal_compile(e, &src),
            Ok((Err(e), _, _)) if e == NATIVE_RUN => run_native_build(file, &args),
            Ok((Err(e), line, trace)) => {
                fatal_runtime(&e, line, &src, &trace);
            }
            Ok(_) => {}
        }
        return;
    }

    let kind = build_kind(&args);
    let ptr_size = if kind == BuildKind::Freestanding {
        let tgt = opt_value(&args, "--target")
            .unwrap_or_else(|| lumenc::freestanding::TARGET.into());
        lumenc::freestanding::ptr_size_for_target(&tgt).unwrap_or(8)
    } else {
        8
    };
    let compile_target = if kind == BuildKind::Freestanding {
        None
    } else {
        selected_hosted_target(&args)
    };
    let prog = match lumenc::compile_with_target(
        &src,
        &base_dir,
        optimize,
        ptr_size,
        compile_target,
    ) {
        Ok(p) => p,
        Err(e) => fatal_compile(e, &src),
    };

    match cmd {
        "ast" => println!("{prog:#?}"),
        "check" => {
            // A library-only declaration error must be visible before linking.
            let kind = build_kind(&args);
            if matches!(kind, BuildKind::Cdylib | BuildKind::Staticlib | BuildKind::Obj) {
                match ExportPlan::from_program(&prog) {
                    Ok(p) if !p.is_empty() => {}
                    Ok(_) => fatal(&format!(
                        "error: --kind {} requires at least one `export fn`",
                        kind_name(kind)
                    )),
                    Err(e) => fatal(&format!("error: {e}")),
                }
            }
            if kind == BuildKind::Freestanding {
                let target = opt_value(&args, "--target")
                    .unwrap_or_else(|| lumenc::freestanding::TARGET.into());
                if let Err(e) = lumenc::freestanding::generate_ir_for_target(&prog, &target) {
                    fatal_pretty("compile (freestanding subset)", &e, &src);
                }
                println!("{file}: OK (parses and compiles)");
                return;
            }
            // Validate every lowerer that `build` could use. Previously `check`
            // ran only the asm backend, so an LLVM-only rejection was invisible
            // (P3-13). Both backends now support FFI equally.
            if let Err(e) = codegen::Codegen::new().generate(&prog) {
                if !e.contains("require the LLVM backend") && !e.contains("requires the LLVM backend") {
                    fatal_pretty("compile (asm backend)", &e, &src);
                }
            }
            if let Err(e) = lumenc::llvmgen::LlvmGen::new().generate(&prog) {
                fatal_pretty("compile (llvm backend)", &e, &src);
            }
            println!("{file}: OK (parses and compiles)");
        }
        "emit" => {
            if let Some(gb) = opt_value(&args, "--gpu-backend") {
                let backend = match lumenc::gpugen::GpuBackend::parse(&gb) {
                    Ok(b) => b,
                    Err(e) => fatal_pretty("compile", &e, &src),
                };
                match lumenc::gpugen::generate_gpu_code(&prog, backend) {
                    Ok(code) => println!("{code}"),
                    Err(e) => fatal_pretty("compile", &e, &src),
                }
                return;
            }
            let emit_kind = build_kind(&args);
            let flags = BuildFlags::parse(&args);
            let target = opt_value(&args, "--target")
                .unwrap_or_else(|| host_target_triple().into());
            let use_llvm = match backend_choice(&args).as_deref() {
                Some("llvm") => true,
                Some("asm") | Some("gcc") => false,
                _ => target != "x86_64-pc-windows-gnu",
            };
            if emit_kind == BuildKind::Obj {
                let llvm = choose_backend(&prog, &args);
                build_obj(&prog, file, &src, &args, llvm);
            } else if emit_kind == BuildKind::Freestanding {
                let fs_target = opt_value(&args, "--target")
                    .unwrap_or_else(|| lumenc::freestanding::TARGET.into());
                let dbg_f = if flags.debug { Some(file.as_str()) } else { None };
                match lumenc::freestanding::generate_ir_for_target_with_debug(&prog, &fs_target, dbg_f) {
                    Ok(ir) => println!("{ir}"),
                    Err(e) => fatal_pretty("compile", &e, &src),
                }
            } else if use_llvm {
                if !is_supported_hosted_target(&target) {
                    fatal(&format!(
                        "error: unsupported hosted target '{target}' (supported: {})",
                        SUPPORTED_HOSTED_TARGETS.join(", ")
                    ));
                }
                let mut gen = lumenc::llvmgen::LlvmGen::new().with_target(&target);
                if flags.debug {
                    gen = gen.with_debug_info(file);
                }
                let ir = if matches!(emit_kind, BuildKind::Cdylib | BuildKind::Staticlib) {
                    ExportPlan::from_program_for_target(&prog, &target)
                        .and_then(|exports| gen.generate_cdylib_for_target(&prog, &exports, &target))
                } else {
                    gen.generate_for_target(&prog, &target)
                };
                match ir {
                    Ok(ir) => println!("{ir}"),
                    Err(e) => fatal_pretty("compile", &e, &src),
                }
            } else {
                if target != "x86_64-pc-windows-gnu" {
                    fatal(&format!(
                        "error: asm backend is x86_64-pc-windows-gnu only; use '--backend llvm --target {target}'"
                    ));
                }
                match codegen::Codegen::new().generate(&prog) {
                    Ok(asm) => println!("{asm}"),
                    Err(e) => fatal_pretty("compile", &e, &src),
                }
            }
        }
        "build" => build(&prog, file, &src, &args),
        other => {
            eprintln!("unknown command: {other}");
            std::process::exit(2);
        }
    }
}

// Explicit backend pick, if any: --backend <x>, --backend=<x>, or LUMEN_BACKEND.
// Returns lowercased "llvm"/"asm"/"gcc"; None means "use the default".
#[derive(Clone, Copy, PartialEq, Eq)]
enum BuildKind {
    Exe,
    Cdylib,
    Staticlib,
    Obj,
    Freestanding,
}

fn build_kind(args: &[String]) -> BuildKind {
    let mut kind = BuildKind::Exe;
    let mut i = 3;
    while i < args.len() {
        if let Some(v) = args[i].strip_prefix("--kind=") {
            kind = parse_kind(v);
        } else if args[i] == "--kind" {
            let Some(v) = args.get(i + 1) else {
                fatal("error: --kind needs 'exe' or 'cdylib'");
            };
            kind = parse_kind(v);
            i += 1;
        }
        i += 1;
    }
    kind
}

fn kind_name(kind: BuildKind) -> &'static str {
    match kind {
        BuildKind::Exe => "exe",
        BuildKind::Cdylib => "cdylib",
        BuildKind::Staticlib => "staticlib",
        BuildKind::Obj => "obj",
        BuildKind::Freestanding => "freestanding",
    }
}

/// Backend selector. LLVM is the default (emits IR, links via clang+lld); if the
/// LLVM toolchain isn't installed we fall back to the asm+gcc backend. Override
/// either way: LUMEN_BACKEND=llvm|asm (or gcc), or --backend <x>.
fn choose_backend(_prog: &ast::Program, args: &[String]) -> bool {
    let pick = backend_choice(args);
    match pick.as_deref() {
        Some("llvm") => true,
        Some("asm") | Some("gcc") => false,
        _ => {
            if !cfg!(windows) {
                return true;
            }
            let ok = lumenc::llvm::find_clang().is_some() && lumenc::llvm::find_lld().is_some();
            if !ok {
                eprintln!("note: LLVM toolchain not found, using the gcc backend");
            }
            ok
        }
    }
}

fn parse_kind(v: &str) -> BuildKind {
    match v.to_ascii_lowercase().as_str() {
        "exe" | "bin" => BuildKind::Exe,
        "cdylib" | "dll" => BuildKind::Cdylib,
        "staticlib" | "static" | "lib" => BuildKind::Staticlib,
        "obj" | "object" => BuildKind::Obj,
        "freestanding" | "bare" | "none" => BuildKind::Freestanding,
        other => fatal(&format!(
            "error: unknown --kind '{other}' (expected 'exe', 'cdylib', 'staticlib', 'obj', or 'freestanding')"
        )),
    }
}

fn backend_choice(args: &[String]) -> Option<String> {
    for (i, a) in args.iter().enumerate() {
        if let Some(v) = a.strip_prefix("--backend=") {
            return Some(v.to_lowercase());
        }
        if a == "--backend" {
            if let Some(v) = args.get(i + 1) {
                return Some(v.to_lowercase());
            }
        }
    }
    std::env::var("LUMEN_BACKEND")
        .ok()
        .map(|v| v.to_lowercase())
}

const SUPPORTED_HOSTED_TARGETS: &[&str] = &[
    "x86_64-pc-windows-gnu",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "wasm32-wasi",
];

fn is_supported_hosted_target(t: &str) -> bool {
    SUPPORTED_HOSTED_TARGETS.contains(&t)
}

/// The target whose platform modules (the desktop `ui` backends) imports
/// resolve to. Targets outside `HostedTarget` resolve without that selection.
fn selected_hosted_target(args: &[String]) -> Option<lumenc::hosted_target::HostedTarget> {
    lumenc::hosted_target::HostedTarget::parse(&hosted_target(args))
}

fn hosted_target(args: &[String]) -> String {
    let t = opt_value(args, "--target").unwrap_or_else(|| host_target_triple().into());
    if !is_supported_hosted_target(&t) && lumenc::freestanding::is_supported_target(&t) {
        fatal(&format!(
            "error: target '{t}' has no hosted runtime; it requires --kind freestanding"
        ));
    }
    if !is_supported_hosted_target(&t) {
        fatal(&format!(
            "error: unsupported target '{t}' (supported: {})",
            SUPPORTED_HOSTED_TARGETS.join(", ")
        ));
    }
    t
}

fn build(prog: &ast::Program, file: &str, src: &str, args: &[String]) {
    let kind = build_kind(args);
    if kind == BuildKind::Freestanding {
        return build_freestanding(prog, file, src, args);
    }
    let target = hosted_target(args);
    let mut use_llvm = choose_backend(prog, args);
    if target != "x86_64-pc-windows-gnu" {
        if backend_choice(args).as_deref() == Some("asm") {
            fatal(&format!(
                "error: asm backend builds x86_64-pc-windows-gnu only; use '--backend llvm --target {target}'"
            ));
        }
        use_llvm = true;
    }

    match kind {
        BuildKind::Cdylib => return build_cdylib(prog, file, src, args, use_llvm),
        BuildKind::Staticlib => return build_staticlib(prog, file, src, args, use_llvm),
        BuildKind::Obj => return build_obj(prog, file, src, args, use_llvm),
        BuildKind::Exe | BuildKind::Freestanding => {}
    }

    if use_llvm {
        return build_llvm(prog, file, src, args);
    }

    let asm = match codegen::Codegen::new().generate(prog) {
        Ok(a) => a,
        Err(e) => fatal_pretty("compile", &e, src),
    };

    let flags = BuildFlags::parse(args);
    let mut out = format!(
        "{}.exe",
        Path::new(file).file_stem().unwrap().to_string_lossy()
    );
    let mut icon: Option<String> = flags.icon.clone();
    let mut native = false; // --native: add -march=native (non-portable, this box)
    let windows_gui = target == "x86_64-pc-windows-gnu" && has_flag(args, "--windows-gui");
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "-o" if i + 1 < args.len() => {
                out = args[i + 1].clone();
                i += 2;
            }
            "--icon" => i += 2,
            a if a.starts_with("--icon=") => i += 1,
            "--native" => {
                native = true;
                i += 1;
            }
            "--windows-gui" => i += 1,
            "--repro" | "-g" | "--debug" | "--release" | "-O0" | "-O1" | "-O2" | "-O3"
            | "--asan" | "--ubsan" | "--tsan" | "--no-cache" => i += 1,
            "-L" | "-l" => i += 2,
            a if a.starts_with("-L") || a.starts_with("-l") => i += 1,
            "--backend" | "--kind" | "--target" => i += 2,
            a if a.starts_with("--backend=")
                || a.starts_with("--kind=")
                || a.starts_with("--target=") =>
            {
                i += 1;
            }
            other => {
                eprintln!("warning: ignoring unknown build flag '{other}'");
                i += 1;
            }
        }
    }
    let _ = &mut icon;

    let stem = out.trim_end_matches(".exe");
    let asm_path = format!("{stem}.s");
    if let Err(e) = std::fs::write(&asm_path, &asm) {
        fatal(&format!("error writing asm: {e}"));
    }
    let icon_obj = icon.as_deref().and_then(|p| make_icon(p, stem));

    // Find gcc ourselves (env override / PATH / known roots) so builds work from
    // a fresh shell with no MinGW on PATH. -ffunction-sections + --gc-sections
    // drop unused code; extern blocks add their own -l flags below.
    let cc = lumenc::toolchain::find_cc()
        .unwrap_or_else(|| fatal(&format!("error: {}", lumenc::toolchain::install_hint())));
    // Opt level: -O3 -flto=auto by default (=auto: parallel LTRANS jobs, and no
    // "using serial compilation" warning from lto-wrapper); LUMEN_CC_OPT overrides (e.g. "-O2" or
    // "-O0 -g"). --native or LUMEN_MARCH=native adds -march=native, which bakes
    // in this box's ISA (faster, non-portable), so it stays opt-in.
    let opt = flags.opt_for_gcc();
    let want_native = native || std::env::var("LUMEN_MARCH").as_deref() == Ok("native");

    // The C runtime is the same for every program, so compile it once per
    // compiler/gcc/flag combination and reuse the object (TOOL-01). With the
    // default -flto the cached object carries GIMPLE, so the final link still
    // optimizes across the program and the runtime. Fall back to compiling the
    // source in the link step if caching is off or fails.
    let cached_rt = if flags.no_cache {
        None
    } else {
        cached_gcc_runtime(&cc, &opt, flags.debug, want_native).ok()
    };
    let rt_path = match &cached_rt {
        Some(p) => p.to_string_lossy().into_owned(),
        None => {
            let p = format!("{stem}_rt.c");
            if let Err(e) = std::fs::write(&p, LUMEN_RUNTIME) {
                fatal(&format!("error writing runtime: {e}"));
            }
            p
        }
    };

    let mut cmd = Command::new(&cc.program);
    // Put gcc's own bin on the child PATH so it finds its as/ld.
    prepend_path(&mut cmd, cc.bin_dir.as_deref());
    for f in opt.split_whitespace() {
        cmd.arg(f);
    }
    if flags.debug {
        cmd.arg("-g");
    }
    if want_native {
        cmd.arg("-march=native");
    }
    if !flags.debug {
        cmd.arg("-s");
    }
    cmd.args([
        "-ffunction-sections",
        "-fdata-sections",
        "-Wl,--gc-sections",
        "-o",
        &out,
        &asm_path,
        &rt_path,
        "-lm",
        "-lws2_32", // net module (Winsock2); --gc-sections drops it if unused
    ]);
    if windows_gui {
        // GCC drives GNU ld here, which spells the option without the slash.
        cmd.arg("-Wl,--subsystem,windows");
    }
    if let Some(obj) = &icon_obj {
        cmd.arg(obj);
    }
    apply_extlibs(&mut cmd, prog);
    flags.apply_link_args(&mut cmd);
    apply_native_manifest_args(&mut cmd, file);
    match cmd.status() {
        Ok(s) if s.success() => {
            if cached_rt.is_none() {
                let _ = std::fs::remove_file(&rt_path);
            }
            if let Some(obj) = &icon_obj {
                let _ = std::fs::remove_file(obj);
            }
            if has_flag(args, "--repro") {
                write_build_report(
                    &out,
                    "x86_64-pc-windows-gnu",
                    "asm",
                    src,
                    args,
                    &[&out, &asm_path],
                );
            }
            println!("built {out}  (assembly: {asm_path})");
        }
        Ok(s) => fatal(&format!("linker failed with status {:?}", s.code())),
        Err(e) => fatal(&format!(
            "could not run gcc (is the GNU toolchain installed?): {e}"
        )),
    }
}

// Prepend `dir` to the child command's PATH so a located tool finds its
// siblings (gcc -> as/ld) even when the parent shell's PATH lacks them.
fn prepend_path(cmd: &mut Command, dir: Option<&Path>) {
    // Child PATH = clang's own bin + every known toolchain root + the inherited
    // PATH. The forked clang (C:/llvm-build/bin) is dynamically linked against
    // MSYS runtime DLLs (libstdc++-6, libgcc_s_seh-1, libwinpthread-1) that live
    // in C:/msys64/mingw64/bin, so those dirs MUST be reachable or the child dies
    // with 0xC0000135 (DLL not found) when run from a clean shell.
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    if let Some(d) = dir {
        paths.push(d.to_path_buf());
    }
    paths.extend(lumenc::llvm::bins());
    if let Some(old) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&old));
    }
    if let Ok(joined) = std::env::join_paths(paths) {
        cmd.env("PATH", joined);
    }
}

/// Build a shared library (`.dll` / `.so` / `.dylib`) with an explicit C ABI.
fn build_cdylib(
    prog: &ast::Program,
    file: &str,
    src: &str,
    args: &[String],
    use_llvm: bool,
) {
    let target = hosted_target(args);
    let is_windows = target.contains("windows");
    let is_darwin = target.contains("darwin");
    let is_wasm = target.starts_with("wasm32");
    let exports = match ExportPlan::from_program_for_target(prog, &target) {
        Ok(p) => p,
        Err(e) => fatal(&format!("error: {e}")),
    };
    if exports.is_empty() {
        fatal(
            "error: --kind cdylib requires at least one `export fn` (nothing would be callable)",
        );
    }
    let default_ext = if is_wasm {
        "wasm"
    } else if is_darwin {
        "dylib"
    } else if !is_windows {
        "so"
    } else {
        "dll"
    };
    let mut out = format!(
        "{}.{default_ext}",
        Path::new(file).file_stem().unwrap().to_string_lossy()
    );
    let mut native = false;
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "-o" if i + 1 < args.len() => {
                out = args[i + 1].clone();
                i += 2;
            }
            "--kind" | "--backend" | "--target" => i += 2,
            a if a.starts_with("--kind=")
                || a.starts_with("--backend=")
                || a.starts_with("--target=") =>
            {
                i += 1;
            }
            "--native" => {
                native = true;
                i += 1;
            }
            "--repro" | "-g" | "--debug" | "--release" | "-O0" | "-O1" | "-O2" | "-O3"
            | "--asan" | "--ubsan" | "--tsan" | "--no-cache" | "--lto" | "--fast-math" => i += 1,
            "-L" | "-l" => i += 2,
            a if a.starts_with("-L") || a.starts_with("-l") => i += 1,
            "--icon" => {
                eprintln!("warning: --icon is ignored for a DLL (icons are executable resources)");
                i += 2;
            }
            other => {
                eprintln!("warning: ignoring unknown build flag '{other}'");
                i += 1;
            }
        }
    }

    if Path::new(&out).extension().is_none() {
        out.push('.');
        out.push_str(default_ext);
    } else {
        let lower = out.to_ascii_lowercase();
        if !(lower.ends_with(".dll") || lower.ends_with(".so") || lower.ends_with(".dylib") || lower.ends_with(".wasm")) {
            fatal(&format!("error: cdylib output must end in .{default_ext}"));
        }
    }
    let stem = Path::new(&out)
        .with_extension("")
        .to_string_lossy()
        .into_owned();
    let lib_name = Path::new(&out)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let def_path = format!("{stem}.def");
    let header_path = format!("{stem}.h");
    let extern_path = format!("{stem}.extern.lm");
    let implib_path = format!("{stem}.dll.a");
    let rt_path = format!("{stem}_rt.c");

    if is_windows {
        if let Err(e) = std::fs::write(&def_path, exports.def_file(&lib_name)) {
            fatal(&format!("error writing .def: {e}"));
        }
    }
    if let Err(e) = std::fs::write(&header_path, exports.c_header(&lib_name)) {
        fatal(&format!("error writing header: {e}"));
    }
    if let Err(e) = std::fs::write(&extern_path, exports.emit_lumen_extern(&lib_name)) {
        fatal(&format!("error writing .extern.lm: {e}"));
    }
    let flags = BuildFlags::parse(args);
    let want_lto = has_flag(args, "--lto");
    let cpu = opt_value(args, "--cpu");
    let fast_math = has_flag(args, "--fast-math");
    let mut temp_rt_path: Option<String> = None;

    let mut command = if use_llvm {
        let mut gen = lumenc::llvmgen::LlvmGen::new();
        if flags.debug {
            gen = gen.with_debug_info(file);
        }
        let ll = match gen.generate_cdylib_for_target(prog, &exports, &target) {
            Ok(s) => s,
            Err(e) => fatal_pretty("compile", &e, src),
        };
        let ll_path = format!("{stem}.ll");
        if let Err(e) = std::fs::write(&ll_path, &ll) {
            fatal(&format!("error writing ir: {e}"));
        }
        let clang = lumenc::llvm::find_clang()
            .unwrap_or_else(|| fatal(&format!("error: {}", lumenc::llvm::install_hint())));
        let opt = flags.opt_for_llvm();
        let march_flag = if native || std::env::var("LUMEN_MARCH").as_deref() == Ok("native") {
            Some("-march=native".to_string())
        } else {
            cpu.as_ref().map(|c| format!("-march={c}"))
        };
        let pic = !is_windows && !is_wasm;
        let rt_input = if flags.sanitizers.is_empty() {
            match cached_runtime_artifact(
                &clang,
                &target,
                &opt,
                march_flag.as_deref(),
                fast_math,
                want_lto,
                None,
                pic,
            ) {
                Ok(cached) => cached.to_string_lossy().into_owned(),
                Err(_) => {
                    if let Err(e) = std::fs::write(&rt_path, LUMEN_RUNTIME) {
                        fatal(&format!("error writing runtime: {e}"));
                    }
                    temp_rt_path = Some(rt_path.clone());
                    rt_path.clone()
                }
            }
        } else {
            if let Err(e) = std::fs::write(&rt_path, LUMEN_RUNTIME) {
                fatal(&format!("error writing runtime: {e}"));
            }
            temp_rt_path = Some(rt_path.clone());
            rt_path.clone()
        };
        let mut cmd = Command::new(&clang.program);
        prepend_path(&mut cmd, clang.bin_dir.as_deref());
        cmd.arg(format!("--target={}", lumenc::llvmgen::llvm_triple(&target)));
        for f in opt.split_whitespace() {
            cmd.arg(f);
        }
        if flags.debug {
            cmd.arg("-g");
        }
        flags.apply_sanitizer_args(&mut cmd);
        if let Some(m) = &march_flag {
            cmd.arg(m);
        }
        if fast_math {
            cmd.arg("-ffast-math");
        }
        if want_lto {
            cmd.arg("-flto=thin");
        }
        if is_darwin {
            cmd.arg("-dynamiclib");
        } else if is_wasm {
            cmd.arg("-Wl,--no-entry");
        } else {
            cmd.arg("-shared");
            if !is_windows {
                cmd.arg("-fPIC");
            }
        }
        if is_windows {
            cmd.args(["-fuse-ld=lld", "-Wl,/Brepro"]);
        }
        cmd.args(["-Wno-override-module", "-o", &out, &ll_path, &rt_input]);
        if is_windows {
            cmd.arg(&def_path);
            cmd.args(["-lm", "-lws2_32"]);
        } else if is_darwin || is_wasm {
            cmd.arg("-lm");
        } else {
            cmd.args(["-lm", "-lpthread", "-ldl"]);
        }
        println!("cdylib: llvm backend ({ll_path}, target: {target})");
        cmd
    } else {
        if let Err(e) = std::fs::write(&rt_path, LUMEN_RUNTIME) {
            fatal(&format!("error writing runtime: {e}"));
        }
        temp_rt_path = Some(rt_path.clone());
        let asm = match codegen::Codegen::new().generate_cdylib(prog, &exports) {
            Ok(s) => s,
            Err(e) => fatal_pretty("compile", &e, src),
        };
        let asm_path = format!("{stem}.s");
        if let Err(e) = std::fs::write(&asm_path, &asm) {
            fatal(&format!("error writing asm: {e}"));
        }
        let cc = lumenc::toolchain::find_cc()
            .unwrap_or_else(|| fatal(&format!("error: {}", lumenc::toolchain::install_hint())));
        let mut cmd = Command::new(&cc.program);
        prepend_path(&mut cmd, cc.bin_dir.as_deref());
        let opt = std::env::var("LUMEN_CC_OPT").unwrap_or_else(|_| "-O3 -flto=auto".into());
        for f in opt.split_whitespace() {
            cmd.arg(f);
        }
        if native || std::env::var("LUMEN_MARCH").as_deref() == Ok("native") {
            cmd.arg("-march=native");
        }
        cmd.args([
            "-s",
            "-shared",
            "-Wl,--no-insert-timestamp",
            "-o",
            &out,
            &asm_path,
            &rt_path,
            &def_path,
            "-lm",
            "-lws2_32",
        ]);
        println!("dll: asm backend ({asm_path})");
        cmd
    };

    if is_windows {
        command.arg(format!("-Wl,--out-implib={implib_path}"));
    }
    apply_extlibs(&mut command, prog);
    flags.apply_link_args(&mut command);
    apply_native_manifest_args(&mut command, file);

    match command.status() {
        Ok(s) if s.success() => {
            if let Some(p) = &temp_rt_path {
                let _ = std::fs::remove_file(p);
            }
            if is_windows {
                if !Path::new(&implib_path).exists() {
                    if let Some(dt) = lumenc::toolchain::find_tool("dlltool", Some("LUMEN_DLLTOOL")) {
                        let status = Command::new(&dt.program)
                            .args(["-d", &def_path, "-l", &implib_path, "-D", &out])
                            .status();
                        if !matches!(status, Ok(s) if s.success()) {
                            eprintln!("warning: dlltool could not create {implib_path}");
                        }
                    }
                }
                if !Path::new(&implib_path).exists() {
                    fatal(&format!(
                        "error: linkage succeeded but no import library was produced at {implib_path}"
                    ));
                }
            }
            if has_flag(args, "--repro") {
                let inputs: Vec<&str> = if is_windows {
                    vec![&out, &header_path, &def_path]
                } else {
                    vec![&out, &header_path]
                };
                write_build_report(
                    &out,
                    &target,
                    if use_llvm { "llvm" } else { "asm" },
                    src,
                    args,
                    &inputs,
                );
            }
            if is_windows {
                println!(
                    "built {out}  (ABI v{}; header: {header_path}; import library: {implib_path}; exports: {})",
                    lumenc::exports::ABI_VERSION,
                    exports.public_names().collect::<Vec<_>>().join(", ")
                );
            } else {
                println!(
                    "built {out}  (ABI v{}; header: {header_path}; exports: {})",
                    lumenc::exports::ABI_VERSION,
                    exports.public_names().collect::<Vec<_>>().join(", ")
                );
            }
        }
        Ok(s) => fatal(&format!("linker failed with status {:?}", s.code())),
        Err(e) => fatal(&format!("could not run the linker: {e}")),
    }
}

fn opt_output(args: &[String], default: String) -> String {
    let mut out = default;
    let mut i = 3;
    while i < args.len() {
        if args[i] == "-o" && i + 1 < args.len() {
            out = args[i + 1].clone();
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn replace_ext(path: &str, ext: &str) -> String {
    Path::new(path).with_extension(ext).to_string_lossy().into_owned()
}

fn file_stem(file: &str) -> String {
    Path::new(file)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Compile a library-mode object (no CRT startup, no `main`): exports plus the
/// one-time initializer, with runtime symbols left undefined.
fn compile_lib_object(
    prog: &ast::Program,
    src: &str,
    obj_path: &str,
    use_llvm: bool,
    exports: &ExportPlan,
    target: &str,
) -> Result<(), String> {
    let _ = src;
    if use_llvm {
        let ll = lumenc::llvmgen::LlvmGen::new()
            .generate_cdylib_for_target(prog, exports, target)?;
        let ll_path = replace_ext(obj_path, "ll");
        std::fs::write(&ll_path, &ll).map_err(|e| format!("error writing ir: {e}"))?;
        let clang = lumenc::llvm::find_clang()
            .ok_or_else(|| lumenc::llvm::install_hint().to_string())?;
        let mut cmd = Command::new(&clang.program);
        prepend_path(&mut cmd, clang.bin_dir.as_deref());
        cmd.arg(format!("--target={}", lumenc::llvmgen::llvm_triple(target)));
        if !target.contains("windows") && !target.starts_with("wasm32") {
            cmd.arg("-fPIC");
        }
        let opt = std::env::var("LUMEN_LLVM_OPT").unwrap_or_else(|_| "-O3".into());
        for f in opt.split_whitespace() {
            cmd.arg(f);
        }
        cmd.args([
            "-c",
            "-Wno-override-module",
            "-o",
            obj_path,
            &ll_path,
        ]);
        match cmd.status() {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => Err(format!("clang -c failed with status {:?}", s.code())),
            Err(e) => Err(format!("could not run clang: {e}")),
        }
    } else {
        let asm = codegen::Codegen::new().generate_cdylib(prog, exports)?;
        let asm_path = replace_ext(obj_path, "s");
        std::fs::write(&asm_path, &asm).map_err(|e| format!("error writing asm: {e}"))?;
        let cc = lumenc::toolchain::find_cc()
            .ok_or_else(|| lumenc::toolchain::install_hint().to_string())?;
        let mut cmd = Command::new(&cc.program);
        prepend_path(&mut cmd, cc.bin_dir.as_deref());
        let opt = std::env::var("LUMEN_CC_OPT").unwrap_or_else(|_| "-O3".into());
        for f in opt.split_whitespace() {
            cmd.arg(f);
        }
        cmd.args(["-c", "-o", obj_path, &asm_path]);
        match cmd.status() {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => Err(format!("gcc -c failed with status {:?}", s.code())),
            Err(e) => Err(format!("could not run gcc: {e}")),
        }
    }
}

/// Compile the bundled runtime to an object for a static library. No LTO: an
/// archive of LTO bitcode needs the linker plugin and is not portable to plain
/// C build systems.
fn compile_runtime_object(stem: &str, use_llvm: bool, target: &str) -> Result<String, String> {
    let c_path = format!("{stem}_rt.c");
    let obj_path = format!("{stem}_rt.o");
    std::fs::write(&c_path, LUMEN_RUNTIME).map_err(|e| format!("error writing runtime: {e}"))?;
    let tool = if use_llvm {
        lumenc::llvm::find_clang()
    } else {
        lumenc::toolchain::find_cc()
    }
    .ok_or_else(|| "no C compiler found for the runtime".to_string())?;
    let mut cmd = Command::new(&tool.program);
    prepend_path(&mut cmd, tool.bin_dir.as_deref());
    if use_llvm {
        cmd.arg(format!("--target={}", lumenc::llvmgen::llvm_triple(target)));
    }
    if !target.contains("windows") && !target.starts_with("wasm32") {
        cmd.arg("-fPIC");
    }
    cmd.args(["-c", "-O2", "-o", &obj_path, &c_path]);
    let status = cmd.status();
    let _ = std::fs::remove_file(&c_path);
    match status {
        Ok(s) if s.success() => Ok(obj_path),
        Ok(s) => Err(format!("runtime compile failed with status {:?}", s.code())),
        Err(e) => Err(format!("could not run the C compiler: {e}")),
    }
}

fn archive(objects: &[String], out: &str) -> Result<(), String> {
    let ar = lumenc::toolchain::find_tool("ar", Some("LUMEN_AR"))
        .or_else(|| lumenc::toolchain::find_tool("llvm-ar", Some("LUMEN_AR")))
        .ok_or_else(|| {
            "no archiver found (install GNU ar or llvm-ar, or set LUMEN_AR)".to_string()
        })?;
    // Replacing an existing archive must not retain members from a previous
    // build with different object names.
    let _ = std::fs::remove_file(out);
    let mut cmd = Command::new(&ar.program);
    prepend_path(&mut cmd, ar.bin_dir.as_deref());
    cmd.arg("rcs").arg(out).args(objects);
    match cmd.status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("ar failed with status {:?}", s.code())),
        Err(e) => Err(format!("could not run ar: {e}")),
    }
}

/// An ELF-capable LLD. Prefer Rust's bundled `rust-lld` because an MSYS2
/// `ld.lld` can be COFF-only; fall back to PATH. Honors LUMEN_ELF_LLD.
fn find_elf_lld() -> Option<std::path::PathBuf> {
    if let Ok(v) = std::env::var("LUMEN_ELF_LLD") {
        let p = std::path::PathBuf::from(v);
        if p.is_file() {
            return Some(p);
        }
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()?;
    let toolchains = Path::new(&home).join(".rustup/toolchains");
    let mut candidates = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&toolchains) {
        for e in entries.flatten() {
            for (arch, lld_name) in [
                ("x86_64-pc-windows-gnu", "rust-lld.exe"),
                ("x86_64-pc-windows-msvc", "rust-lld.exe"),
                ("x86_64-unknown-linux-gnu", "rust-lld"),
                ("aarch64-unknown-linux-gnu", "rust-lld"),
            ] {
                let p = e
                    .path()
                    .join("lib/rustlib")
                    .join(arch)
                    .join("bin")
                    .join(lld_name);
                if p.is_file() {
                    candidates.push(p);
                }
            }
        }
    }
    candidates.sort();
    if let Some(p) = candidates.into_iter().next() {
        return Some(p);
    }
    lumenc::toolchain::find_tool("ld.lld", Some("LUMEN_LLD")).map(|t| t.program)
}

fn opt_value(args: &[String], flag: &str) -> Option<String> {
    let mut i = 3;
    while i < args.len() {
        if args[i] == flag {
            return args.get(i + 1).cloned();
        }
        if let Some(v) = args[i].strip_prefix(&format!("{flag}=")) {
            return Some(v.to_string());
        }
        i += 1;
    }
    None
}

fn opt_values(args: &[String], flag: &str) -> Vec<String> {
    let mut vals = Vec::new();
    let mut i = 3;
    while i < args.len() {
        if args[i] == flag {
            if let Some(v) = args.get(i + 1) {
                vals.push(v.clone());
                i += 2;
                continue;
            }
        } else if let Some(v) = args[i].strip_prefix(&format!("{flag}=")) {
            vals.push(v.to_string());
        }
        i += 1;
    }
    vals
}

fn find_objcopy() -> Option<std::path::PathBuf> {
    lumenc::llvm::find("llvm-objcopy", Some("LUMEN_OBJCOPY"))
        .or_else(|| lumenc::toolchain::find_tool("objcopy", Some("LUMEN_OBJCOPY")))
        .map(|t| t.program)
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().skip(3).any(|a| a == flag)
}

fn tool_version(program: &Path) -> String {
    match Command::new(program).arg("--version").output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string(),
        _ => "unavailable".to_string(),
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn sha_file(path: &str) -> String {
    match std::fs::read(path) {
        Ok(bytes) => lumenc::sha256::to_hex(&lumenc::sha256::digest(&bytes)),
        Err(_) => "missing".to_string(),
    }
}

/// Write a reproducible-build report next to the artifact: toolchain versions,
/// flags, source hash, and artifact hashes. This is evidence, not a guarantee;
/// the runner compares hashes across two builds.
fn write_build_report(
    out: &str,
    target: &str,
    backend: &str,
    src: &str,
    args: &[String],
    artifacts: &[&str],
) {
    let mut flags: Vec<String> = Vec::new();
    let mut i = 3;
    while i < args.len() {
        if args[i] == "--repro" {
            i += 1;
            continue;
        }
        flags.push(args[i].clone());
        i += 1;
    }
    let flags_json = flags
        .iter()
        .map(|f| format!("\"{}\"", json_escape(f)))
        .collect::<Vec<_>>()
        .join(",");
    let mut art_json = Vec::new();
    for a in artifacts {
        art_json.push(format!(
            "\"{}\":\"{}\"",
            json_escape(a),
            sha_file(a)
        ));
    }
    let mut tools = Vec::new();
    if let Some(c) = lumenc::llvm::find_clang() {
        tools.push(format!("\"clang\":\"{}\"", json_escape(&tool_version(&c.program))));
        tools.push(format!(
            "\"clang_path\":\"{}\"",
            json_escape(&c.program.display().to_string())
        ));
    }
    if let Some(g) = lumenc::toolchain::find_cc() {
        tools.push(format!("\"gcc\":\"{}\"", json_escape(&tool_version(&g.program))));
    }
    let report = format!(
        "{{\n  \"schema\": 1,\n  \"compiler\": \"{}\",\n  \"target\": \"{}\",\n  \"backend\": \"{}\",\n  \"flags\": [{}],\n  \"source_sha256\": \"{}\",\n  \"artifacts\": {{{}}},\n  \"toolchain\": {{{}}}\n}}\n",
        env!("CARGO_PKG_VERSION"),
        json_escape(target),
        backend,
        flags_json,
        lumenc::sha256::to_hex(&lumenc::sha256::digest(src.as_bytes())),
        art_json.join(","),
        tools.join(",")
    );
    let path = format!("{out}.build.json");
    match std::fs::write(&path, report) {
        Ok(()) => println!("repro: {path}"),
        Err(e) => eprintln!("warning: could not write {path}: {e}"),
    }
}

/// Locate a COFF/PE `lld-link` (preferred) or `rust-lld` in `link` flavor.
fn find_coff_lld() -> Option<(std::path::PathBuf, bool)> {
    if let Some(t) = lumenc::llvm::find("lld-link", Some("LUMEN_LLD_LINK")) {
        return Some((t.program, false));
    }
    if let Some(t) = lumenc::toolchain::find_tool("lld-link", Some("LUMEN_LLD_LINK")) {
        return Some((t.program, false));
    }
    if let Some(p) = find_elf_lld() {
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let is_generic =
            stem.eq_ignore_ascii_case("lld") || stem.eq_ignore_ascii_case("rust-lld");
        return Some((p, is_generic));
    }
    None
}

/// Bare-metal freestanding image (`i686`/`x86_64`/`aarch64`/`riscv64`/`thumbv7em` ELF),
/// native Windows kernel driver (`.sys`), or UEFI application (`.efi`).
fn build_freestanding(prog: &ast::Program, file: &str, src: &str, args: &[String]) {
    if matches!(backend_choice(args).as_deref(), Some("asm") | Some("gcc")) {
        fatal("error: --kind freestanding uses LLVM IR only; remove --backend asm");
    }
    let target = opt_value(args, "--target").unwrap_or_else(|| lumenc::freestanding::TARGET.into());
    if !lumenc::freestanding::is_supported_target(&target) {
        fatal(&format!(
            "error: unsupported freestanding target '{target}' (supported: {}, {}, {}, {}, {}, {}, {}, {}, {})",
            lumenc::freestanding::TARGET,
            lumenc::freestanding::TARGET_X86_64,
            lumenc::freestanding::TARGET_AARCH64,
            lumenc::freestanding::TARGET_RISCV64,
            lumenc::freestanding::TARGET_THUMBV7EM,
            lumenc::freestanding::TARGET_WIN_DRIVER,
            lumenc::freestanding::TARGET_AARCH64_WIN_DRIVER,
            lumenc::freestanding::TARGET_UEFI,
            lumenc::freestanding::TARGET_AARCH64_UEFI
        ));
    }

    let extra_libs = opt_values(args, "--link-lib");
    let extra_lib_paths = opt_values(args, "--lib-path");
    let custom_entry = opt_value(args, "--entry");
    let no_red_zone = has_flag(args, "--no-red-zone");
    let no_simd = has_flag(args, "--no-simd");
    let mcmodel_kernel = opt_value(args, "--mcmodel").as_deref() == Some("kernel")
        || has_flag(args, "--mcmodel=kernel");
    let boot_proto = opt_value(args, "--boot-proto").unwrap_or_else(|| "multiboot1".into());
    let higher_half = has_flag(args, "--higher-half");

    let is_pe_drv = target == lumenc::freestanding::TARGET_WIN_DRIVER
        || target == lumenc::freestanding::TARGET_AARCH64_WIN_DRIVER;
    let is_pe_uefi = target == lumenc::freestanding::TARGET_UEFI
        || target == lumenc::freestanding::TARGET_AARCH64_UEFI;
    let flags = BuildFlags::parse(args);
    let dbg_f = if flags.debug { Some(file) } else { None };
    let is_pe_arm64 = target == lumenc::freestanding::TARGET_AARCH64_WIN_DRIVER
        || target == lumenc::freestanding::TARGET_AARCH64_UEFI;
    if is_pe_drv || is_pe_uefi {
        let def_ext = if is_pe_uefi { "efi" } else { "sys" };
        let mut out = opt_output(args, format!("{}.{def_ext}", file_stem(file)));
        if Path::new(&out).extension().is_none() {
            out.push('.');
            out.push_str(def_ext);
        } else if !out.to_ascii_lowercase().ends_with(&format!(".{def_ext}")) {
            fatal(&format!(
                "error: freestanding {target} output must end in .{def_ext}"
            ));
        }
        let stem = Path::new(&out)
            .with_extension("")
            .to_string_lossy()
            .into_owned();
        let ir = match lumenc::freestanding::generate_ir_for_target_with_debug(prog, &target, dbg_f) {
            Ok(ir) => ir,
            Err(e) => fatal_pretty("compile", &e, src),
        };
        let ir_path = format!("{stem}.ll");
        let obj_path = format!("{stem}.obj");
        if let Err(e) = std::fs::write(&ir_path, &ir) {
            fatal(&format!("error writing IR: {e}"));
        }

        let clang = if is_pe_arm64 {
            lumenc::llvm::find_clang_for_target("aarch64")
        } else {
            lumenc::llvm::find_clang()
        }
        .unwrap_or_else(|| fatal(&format!("error: {}", lumenc::llvm::install_hint())));
        let mut ccmd = Command::new(&clang.program);
        prepend_path(&mut ccmd, clang.bin_dir.as_deref());
        ccmd.args([
            &format!("--target={target}"),
            "-ffreestanding",
            "-fno-stack-protector",
            "-fno-builtin",
            "-O2",
        ]);
        if !is_pe_arm64 {
            ccmd.arg("-mno-stack-arg-probe");
            if no_red_zone {
                ccmd.arg("-mno-red-zone");
            }
            if mcmodel_kernel {
                ccmd.arg("-mcmodel=kernel");
            }
        }
        if no_simd {
            if is_pe_arm64 {
                ccmd.arg("-mgeneral-regs-only");
            } else {
                ccmd.args(["-mno-sse", "-mno-sse2", "-mno-avx", "-mno-avx2"]);
            }
        }
        ccmd.args(["-c", "-o", &obj_path, &ir_path]);
        let mut result = ccmd.output();
        // Older clang releases know the UEFI target in the backend only and
        // reject its data layout. The Windows target makes the same COFF
        // object there; the linker sets the EFI subsystem.
        if let Ok(o) = &result {
            if !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("data layout") {
                if let Some(arch) = target.strip_suffix("-unknown-uefi") {
                    ccmd.arg(format!("--target={arch}-unknown-windows-gnu"));
                    result = ccmd.output();
                }
            }
        }
        match result {
            Ok(o) if o.status.success() => {}
            Ok(o) => fatal(&format!(
                "freestanding PE IR compile failed:\n{}",
                String::from_utf8_lossy(&o.stderr)
            )),
            Err(e) => fatal(&format!("could not run clang: {e}")),
        }

        let (linker, is_generic) = find_coff_lld().unwrap_or_else(|| {
            fatal("error: no PE/COFF linker (`lld-link` or `rust-lld`) found for Windows driver/UEFI builds")
        });
        let machine = if is_pe_arm64 { "/MACHINE:ARM64" } else { "/MACHINE:X64" };
        let mut lcmd = Command::new(&linker);
        if is_generic {
            lcmd.args(["-flavor", "link"]);
        }
        if is_pe_uefi {
            let entry = custom_entry.as_deref().unwrap_or("efi_main");
            lcmd.args([
                "/SUBSYSTEM:EFI_APPLICATION",
                &format!("/ENTRY:{entry}"),
                "/NODEFAULTLIB",
                machine,
                "/Brepro",
            ]);
        } else {
            let entry = custom_entry.as_deref().unwrap_or("DriverEntry");
            lcmd.args([
                "/DRIVER",
                "/SUBSYSTEM:NATIVE",
                &format!("/ENTRY:{entry}"),
                "/NODEFAULTLIB",
                machine,
                "/Brepro",
            ]);
        }
        for dir in &extra_lib_paths {
            lcmd.arg(format!("/LIBPATH:{dir}"));
        }
        lcmd.args([&format!("/OUT:{out}"), &obj_path]);
        for lib in &extra_libs {
            if Path::new(lib).is_file() || lib.to_ascii_lowercase().ends_with(".lib") {
                lcmd.arg(lib);
            } else {
                lcmd.arg(format!("{lib}.lib"));
            }
        }
        match lcmd.output() {
            Ok(o) if o.status.success() => {}
            Ok(o) => fatal(&format!(
                "freestanding PE link failed:\n{}",
                String::from_utf8_lossy(&o.stderr)
            )),
            Err(e) => fatal(&format!("could not run lld-link: {e}")),
        }

        if has_flag(args, "--repro") {
            write_build_report(&out, &target, "llvm", src, args, &[&out, &ir_path]);
        }
        println!("built {out}  (freestanding PE {target}: no CRT, no GC; IR: {ir_path})");
        return;
    }

    let mut out = opt_output(args, format!("{}.elf", file_stem(file)));
    if Path::new(&out).extension().is_none() {
        out.push_str(".elf");
    } else if !out.to_ascii_lowercase().ends_with(".elf") {
        fatal("error: freestanding output must end in .elf");
    }
    let stem = Path::new(&out)
        .with_extension("")
        .to_string_lossy()
        .into_owned();

    let ir = match lumenc::freestanding::generate_ir_for_target_with_debug(prog, &target, dbg_f) {
        Ok(ir) => ir,
        Err(e) => fatal_pretty("compile", &e, src),
    };
    let ir_path = format!("{stem}.ll");
    if let Err(e) = std::fs::write(&ir_path, &ir) {
        fatal(&format!("error writing IR: {e}"));
    }

    let no_start_stub = has_flag(args, "--no-start-stub");
    let custom_ld = opt_value(args, "--linker-script");
    let ld_path = if let Some(p) = custom_ld {
        p
    } else {
        let p = format!("{stem}.ld");
        let ld_src = match target.as_str() {
            lumenc::freestanding::TARGET_X86_64 if higher_half => {
                lumenc::freestanding::linker_script_x86_64_higher_half()
            }
            lumenc::freestanding::TARGET_X86_64 => lumenc::freestanding::linker_script_x86_64(),
            lumenc::freestanding::TARGET_AARCH64 => lumenc::freestanding::linker_script_aarch64(),
            lumenc::freestanding::TARGET_RISCV64 => lumenc::freestanding::linker_script_riscv64(),
            lumenc::freestanding::TARGET_THUMBV7EM => lumenc::freestanding::linker_script_thumbv7em(),
            _ => lumenc::freestanding::linker_script(),
        };
        if let Err(e) = std::fs::write(&p, ld_src) {
            fatal(&format!("error writing linker script: {e}"));
        }
        p
    };

    let clang = match target.as_str() {
        lumenc::freestanding::TARGET_AARCH64 => lumenc::llvm::find_clang_for_target("aarch64"),
        lumenc::freestanding::TARGET_RISCV64 => lumenc::llvm::find_clang_for_target("riscv64"),
        lumenc::freestanding::TARGET_THUMBV7EM => lumenc::llvm::find_clang_for_target("arm"),
        _ => lumenc::llvm::find_clang(),
    }
    .unwrap_or_else(|| fatal(&format!("error: {}", lumenc::llvm::install_hint())));

    let user_obj = format!("{stem}.fs.o");
    let mut ccmd = Command::new(&clang.program);
    prepend_path(&mut ccmd, clang.bin_dir.as_deref());
    ccmd.args([
        &format!("--target={target}"),
        "-ffreestanding",
        "-fno-stack-protector",
        "-fno-pic",
        "-O2",
    ]);
    if target == lumenc::freestanding::TARGET_X86_64 && (no_red_zone || !has_flag(args, "--red-zone")) {
        ccmd.arg("-mno-red-zone");
    }
    if target == lumenc::freestanding::TARGET_THUMBV7EM {
        ccmd.args(["-mthumb", "-mcpu=cortex-m4"]);
        if no_simd {
            ccmd.arg("-mfloat-abi=soft");
        } else {
            ccmd.args(["-mfpu=fpv4-sp-d16", "-mfloat-abi=hard"]);
        }
    }
    if mcmodel_kernel {
        ccmd.arg("-mcmodel=kernel");
    }
    if no_simd {
        if target == lumenc::freestanding::TARGET_AARCH64 {
            ccmd.arg("-mgeneral-regs-only");
        } else if target == lumenc::freestanding::TARGET || target == lumenc::freestanding::TARGET_X86_64 {
            ccmd.args(["-mno-sse", "-mno-sse2", "-mno-avx", "-mno-avx2"]);
        }
    }
    ccmd.args(["-c", "-o", &user_obj, &ir_path]);
    match ccmd.output() {
        Ok(o) if o.status.success() => {}
        Ok(o) => fatal(&format!(
            "freestanding IR compile failed:\n{}",
            String::from_utf8_lossy(&o.stderr)
        )),
        Err(e) => fatal(&format!("could not run clang: {e}")),
    }

    let mut link_inputs: Vec<String> = Vec::new();
    if !no_start_stub {
        let start_path = format!("{stem}_start.s");
        let start_obj = format!("{stem}.start.o");
        let asm_src = match target.as_str() {
            lumenc::freestanding::TARGET_X86_64 if boot_proto == "multiboot2" => {
                lumenc::freestanding::start_asm_x86_64_multiboot2()
            }
            lumenc::freestanding::TARGET_X86_64 => lumenc::freestanding::start_asm_x86_64(),
            lumenc::freestanding::TARGET_AARCH64 => lumenc::freestanding::start_asm_aarch64(),
            lumenc::freestanding::TARGET_RISCV64 => lumenc::freestanding::start_asm_riscv64(),
            lumenc::freestanding::TARGET_THUMBV7EM => lumenc::freestanding::start_asm_thumbv7em(),
            _ => lumenc::freestanding::start_asm(),
        };
        if let Err(e) = std::fs::write(&start_path, asm_src) {
            fatal(&format!("error writing start stub: {e}"));
        }
        let mut scmd = Command::new(&clang.program);
        prepend_path(&mut scmd, clang.bin_dir.as_deref());
        scmd.args([
            &format!("--target={target}"),
            "-c",
            "-o",
            &start_obj,
            &start_path,
        ]);
        match scmd.output() {
            Ok(o) if o.status.success() => {}
            Ok(o) => fatal(&format!(
                "freestanding start-stub compile failed:\n{}",
                String::from_utf8_lossy(&o.stderr)
            )),
            Err(e) => fatal(&format!("could not run clang: {e}")),
        }
        link_inputs.push(start_obj);
    }
    link_inputs.push(user_obj);

    let linker = find_elf_lld().unwrap_or_else(|| {
        fatal(
            "error: no ELF-capable linker found for the freestanding target.\n\
             Install Rust (rust-lld) or an ELF-capable ld.lld, or set LUMEN_ELF_LLD.\n\
             Note: MSYS2's ld.lld can be a COFF-only build and will reject ELF objects.",
        )
    });
    let elf_emul = match target.as_str() {
        lumenc::freestanding::TARGET_X86_64 => "elf_x86_64",
        lumenc::freestanding::TARGET_AARCH64 => "aarch64elf",
        lumenc::freestanding::TARGET_RISCV64 => "elf64lriscv",
        lumenc::freestanding::TARGET_THUMBV7EM => "armelf",
        _ => "elf_i386",
    };
    let wrap_qemu64 = target == lumenc::freestanding::TARGET_X86_64
        && !no_start_stub
        && boot_proto != "multiboot2"
        && !higher_half;
    let link_out = if wrap_qemu64 {
        format!("{stem}.elf64")
    } else {
        out.clone()
    };

    let mut lcmd = Command::new(&linker);
    let is_generic = linker
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("lld") || s.eq_ignore_ascii_case("rust-lld"))
        .unwrap_or(false);
    if is_generic {
        lcmd.args(["-flavor", "gnu"]);
    }
    lcmd.args(["-m", elf_emul, "-static", "-T", &ld_path]);
    if let Some(entry) = &custom_entry {
        lcmd.args(["-e", entry]);
    }
    for dir in &extra_lib_paths {
        lcmd.args(["-L", dir]);
    }
    lcmd.args(["-o", &link_out]);
    for inp in &link_inputs {
        lcmd.arg(inp);
    }
    for lib in &extra_libs {
        if Path::new(lib).is_file() || lib.ends_with(".a") || lib.ends_with(".o") {
            lcmd.arg(lib);
        } else {
            lcmd.arg(format!("-l{lib}"));
        }
    }
    match lcmd.output() {
        Ok(o) if o.status.success() => {}
        Ok(o) => fatal(&format!(
            "freestanding link failed:\n{}",
            String::from_utf8_lossy(&o.stderr)
        )),
        Err(e) => fatal(&format!("could not run the linker: {e}")),
    }

    if wrap_qemu64 {
        let objcopy = find_objcopy().unwrap_or_else(|| {
            fatal("error: `objcopy` or `llvm-objcopy` required to wrap 64-bit Multiboot kernel for QEMU (-kernel)")
        });
        let mut ocmd = Command::new(&objcopy);
        ocmd.args(["-O", "elf32-i386", &link_out, &out]);
        match ocmd.output() {
            Ok(o) if o.status.success() => {}
            Ok(o) => fatal(&format!(
                "freestanding objcopy elf32-i386 wrapper failed:\n{}",
                String::from_utf8_lossy(&o.stderr)
            )),
            Err(e) => fatal(&format!("could not run objcopy: {e}")),
        }
    }

    if has_flag(args, "--repro") {
        write_build_report(
            &out,
            &target,
            "llvm",
            src,
            args,
            &[&out, &ir_path],
        );
    }
    println!(
        "built {out}  (freestanding {target}: no runtime, no libc, no GC; IR: {ir_path})"
    );
}

/// Embeddable static library: library-mode object + runtime object in a `.a`.
fn build_staticlib(
    prog: &ast::Program,
    file: &str,
    src: &str,
    args: &[String],
    use_llvm: bool,
) {
    let target = hosted_target(args);
    let exports = match ExportPlan::from_program_for_target(prog, &target) {
        Ok(p) if !p.is_empty() => p,
        Ok(_) => fatal("error: --kind staticlib requires at least one `export fn`"),
        Err(e) => fatal(&format!("error: {e}")),
    };
    let mut out = opt_output(args, format!("{}.a", file_stem(file)));
    if Path::new(&out).extension().is_none() {
        out.push_str(".a");
    } else if !matches!(
        Path::new(&out)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("a") | Some("lib")
    ) {
        fatal("error: staticlib output must end in .a or .lib");
    }
    let stem = Path::new(&out)
        .with_extension("")
        .to_string_lossy()
        .into_owned();
    let header = format!("{stem}.h");
    if let Err(e) = std::fs::write(&header, exports.c_header(&file_stem(&stem))) {
        fatal(&format!("error writing header: {e}"));
    }
    let obj = format!("{stem}.o");
    if let Err(e) = compile_lib_object(prog, src, &obj, use_llvm, &exports, &target) {
        fatal_pretty("compile", &e, src);
    }
    let rt = match compile_runtime_object(&stem, use_llvm, &target) {
        Ok(p) => p,
        Err(e) => fatal(&format!("error: {e}")),
    };
    match archive(&[obj.clone(), rt.clone()], &out) {
        Ok(()) => {
            let _ = std::fs::remove_file(&obj);
            let _ = std::fs::remove_file(&rt);
            if has_flag(args, "--repro") {
                write_build_report(
                    &out,
                    &target,
                    if use_llvm { "llvm" } else { "asm" },
                    src,
                    args,
                    &[&out, &header],
                );
            }
            println!(
                "built {out}  (static library: {}; header: {header}; no CRT/main)",
                if use_llvm { "llvm" } else { "asm" }
            );
        }
        Err(e) => fatal(&format!("error: {e}")),
    }
}

/// A single relocatable object in library mode, for a host build system.
fn build_obj(
    prog: &ast::Program,
    file: &str,
    src: &str,
    args: &[String],
    use_llvm: bool,
) {
    let target = hosted_target(args);
    let exports = match ExportPlan::from_program_for_target(prog, &target) {
        Ok(p) if !p.is_empty() => p,
        Ok(_) => fatal("error: --kind obj requires at least one `export fn`"),
        Err(e) => fatal(&format!("error: {e}")),
    };
    let mut out = opt_output(args, format!("{}.o", file_stem(file)));
    if Path::new(&out).extension().is_none() {
        out.push_str(".o");
    } else if !matches!(
        Path::new(&out)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("o") | Some("obj")
    ) {
        fatal("error: obj output must end in .o or .obj");
    }
    if let Err(e) = compile_lib_object(prog, src, &out, use_llvm, &exports, &target) {
        fatal_pretty("compile", &e, src);
    }
    if has_flag(args, "--repro") {
        write_build_report(
            &out,
            &target,
            if use_llvm { "llvm" } else { "asm" },
            src,
            args,
            &[&out],
        );
    }
    println!("built {out}  (relocatable object; link with the Lumen runtime)");
}

fn rt_cache_dir() -> std::path::PathBuf {
    if let Ok(v) = std::env::var("LOCALAPPDATA") {
        if !v.trim().is_empty() {
            return std::path::PathBuf::from(v).join("Lumen").join("cache").join("rt");
        }
    }
    if let Ok(v) = std::env::var("XDG_CACHE_HOME") {
        if !v.trim().is_empty() {
            return std::path::PathBuf::from(v).join("lumen").join("cache").join("rt");
        }
    }
    if let Ok(v) = std::env::var("HOME") {
        if !v.trim().is_empty() {
            return std::path::PathBuf::from(v)
                .join(".cache")
                .join("lumen")
                .join("cache")
                .join("rt");
        }
    }
    std::env::temp_dir().join("lumen_rt_cache")
}

// Publish a freshly built cache file without ever replacing an existing one.
// Concurrent builds each compile their own copy; a GCC LTO object carries a
// per-compile ID, so replacing a file another link has already opened makes
// that link fail ("resolution sub id ... not in object file"). A hard link
// creates the target only if it is absent; the first writer wins and later
// copies are discarded. Falls back to an exclusive-create copy where hard
// links are unavailable.
fn publish_cache_file(tmp: &Path, target: &Path) -> bool {
    if !target.is_file() && std::fs::hard_link(tmp, target).is_err() && !target.is_file() {
        if let Ok(mut out) = std::fs::OpenOptions::new().write(true).create_new(true).open(target) {
            let ok = std::fs::File::open(tmp)
                .and_then(|mut inp| std::io::copy(&mut inp, &mut out))
                .is_ok();
            drop(out);
            if !ok {
                let _ = std::fs::remove_file(target);
            }
        }
    }
    let _ = std::fs::remove_file(tmp);
    target.is_file()
}

// Compile the embedded runtime with gcc into the shared runtime cache and
// return the object path. The key covers the runtime source, the gcc version
// line, and every flag that changes the object.
fn cached_gcc_runtime(
    cc: &lumenc::toolchain::Tool,
    opt: &str,
    debug: bool,
    native: bool,
) -> Result<std::path::PathBuf, String> {
    if std::env::var("LUMEN_NO_RT_CACHE").as_deref() == Ok("1") {
        return Err("cache disabled".into());
    }
    let ver = tool_version(&cc.program);
    let mut key_buf = Vec::with_capacity(LUMEN_RUNTIME.len() + 256);
    key_buf.extend_from_slice(LUMEN_RUNTIME.as_bytes());
    key_buf.extend_from_slice(b"|gcc=");
    key_buf.extend_from_slice(ver.as_bytes());
    key_buf.extend_from_slice(b"|opt=");
    key_buf.extend_from_slice(opt.as_bytes());
    key_buf.extend_from_slice(if debug { b"|g=1" } else { b"|g=0" });
    key_buf.extend_from_slice(if native { b"|native=1" } else { b"|native=0" });
    let hex = lumenc::sha256::to_hex(&lumenc::sha256::digest(&key_buf));
    let dir = rt_cache_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create rt cache dir: {e}"))?;
    let target = dir.join(format!("lumen_rt_gcc-{}.o", &hex[..16]));
    if target.is_file() {
        return Ok(target);
    }

    let pid = std::process::id();
    let tmp_c = dir.join(format!(".rtg_{pid}_{}.c", &hex[..8]));
    let tmp_out = dir.join(format!(".rtg_{pid}_{}.o", &hex[..8]));
    std::fs::write(&tmp_c, LUMEN_RUNTIME).map_err(|e| format!("cannot write tmp rt: {e}"))?;
    let mut cmd = Command::new(&cc.program);
    prepend_path(&mut cmd, cc.bin_dir.as_deref());
    for f in opt.split_whitespace() {
        cmd.arg(f);
    }
    if debug {
        cmd.arg("-g");
    }
    if native {
        cmd.arg("-march=native");
    }
    cmd.args(["-ffunction-sections", "-fdata-sections", "-c", "-o"]);
    cmd.arg(&tmp_out);
    cmd.arg(&tmp_c);
    let status = cmd.status();
    let _ = std::fs::remove_file(&tmp_c);
    match status {
        Ok(s) if s.success() && tmp_out.is_file() => {
            if publish_cache_file(&tmp_out, &target) {
                Ok(target)
            } else {
                Err("cached gcc runtime missing after build".into())
            }
        }
        _ => {
            let _ = std::fs::remove_file(&tmp_out);
            Err("failed to compile cached gcc runtime".into())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn cached_runtime_artifact(
    clang: &lumenc::toolchain::Tool,
    target: &str,
    opt: &str,
    march_flag: Option<&str>,
    fast_math: bool,
    want_lto: bool,
    pgo_gen: Option<&str>,
    pic: bool,
) -> Result<std::path::PathBuf, String> {
    if std::env::var("LUMEN_NO_RT_CACHE").as_deref() == Ok("1") {
        return Err("cache disabled".into());
    }
    let llvm_tgt = lumenc::llvmgen::llvm_triple(target);
    let ver = tool_version(&clang.program);
    let mut key_buf = Vec::with_capacity(LUMEN_RUNTIME.len() + 256);
    key_buf.extend_from_slice(LUMEN_RUNTIME.as_bytes());
    key_buf.extend_from_slice(b"|target=");
    key_buf.extend_from_slice(llvm_tgt.as_bytes());
    key_buf.extend_from_slice(b"|clang=");
    key_buf.extend_from_slice(ver.as_bytes());
    key_buf.extend_from_slice(b"|opt=");
    key_buf.extend_from_slice(opt.as_bytes());
    key_buf.extend_from_slice(b"|march=");
    key_buf.extend_from_slice(march_flag.unwrap_or("").as_bytes());
    key_buf.extend_from_slice(if fast_math { b"|fm=1" } else { b"|fm=0" });
    key_buf.extend_from_slice(if want_lto { b"|lto=1" } else { b"|lto=0" });
    key_buf.extend_from_slice(b"|pgo=");
    key_buf.extend_from_slice(pgo_gen.unwrap_or("").as_bytes());
    key_buf.extend_from_slice(if pic { b"|pic=1" } else { b"|pic=0" });
    key_buf.extend_from_slice(b"|sections=1");

    let hex = lumenc::sha256::to_hex(&lumenc::sha256::digest(&key_buf));
    let dir = rt_cache_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create rt cache dir: {e}"))?;
    let ext = if want_lto { "bc" } else { "o" };
    let target = dir.join(format!("lumen_rt-{}.{ext}", &hex[..16]));
    if target.is_file() {
        return Ok(target);
    }

    let pid = std::process::id();
    let tmp_c = dir.join(format!(".rt_{pid}_{}.c", &hex[..8]));
    let tmp_out = dir.join(format!(".rt_{pid}_{}.{ext}", &hex[..8]));
    std::fs::write(&tmp_c, LUMEN_RUNTIME).map_err(|e| format!("cannot write tmp rt: {e}"))?;

    let mut cmd = Command::new(&clang.program);
    prepend_path(&mut cmd, clang.bin_dir.as_deref());
    cmd.arg(format!("--target={llvm_tgt}"));
    for f in opt.split_whitespace() {
        cmd.arg(f);
    }
    // One section per function and datum, so the final link can drop the
    // parts of the runtime a program never calls (TOOL-02).
    cmd.args(["-ffunction-sections", "-fdata-sections"]);
    if pic {
        cmd.arg("-fPIC");
    }
    if let Some(m) = march_flag {
        cmd.arg(m);
    }
    if fast_math {
        cmd.arg("-ffast-math");
    }
    if want_lto {
        cmd.args(["-emit-llvm", "-flto=thin"]);
    }
    if let Some(pgo) = pgo_gen {
        if pgo.is_empty() {
            cmd.arg("-fprofile-instr-generate");
        } else {
            cmd.arg(format!("-fprofile-instr-generate={pgo}"));
        }
    }
    cmd.args(["-c", "-o"]);
    cmd.arg(&tmp_out);
    cmd.arg(&tmp_c);
    let status = cmd.status();
    let _ = std::fs::remove_file(&tmp_c);
    match status {
        Ok(s) if s.success() && tmp_out.is_file() => {
            if publish_cache_file(&tmp_out, &target) {
                Ok(target)
            } else {
                Err("cached runtime artifact missing after build".into())
            }
        }
        _ => {
            let _ = std::fs::remove_file(&tmp_out);
            Err("failed to compile cached runtime".into())
        }
    }
}

fn build_llvm(prog: &ast::Program, file: &str, src: &str, args: &[String]) {
    let target = hosted_target(args);
    let is_windows = target.contains("windows");
    let is_darwin = target.contains("darwin");
    let is_wasm = target.starts_with("wasm32");
    let flags = BuildFlags::parse(args);
    let gpu_arch = opt_value(args, "--gpu-arch").unwrap_or_else(|| "sm_75".into());
    let gpu_backend = opt_value(args, "--gpu-backend")
        .map(|s| lumenc::gpugen::GpuBackend::parse(&s).unwrap_or_else(|e| fatal(&format!("error: {e}"))));
    let native = has_flag(args, "--native") || std::env::var("LUMEN_MARCH").as_deref() == Ok("native");
    let cpu = opt_value(args, "--cpu");
    let fast_math = has_flag(args, "--fast-math");
    let windows_gui = target == "x86_64-pc-windows-gnu" && has_flag(args, "--windows-gui");
    let want_lto = has_flag(args, "--lto");
    let pgo_gen_val = opt_value(args, "--pgo-gen");
    let pgo_gen = if pgo_gen_val.is_some() {
        pgo_gen_val.as_deref()
    } else if has_flag(args, "--pgo-gen") {
        Some("")
    } else {
        None
    };
    let pgo_use = opt_value(args, "--pgo-use");

    let mut gen = lumenc::llvmgen::LlvmGen::new().with_target(&target);
    if flags.debug {
        gen = gen.with_debug_info(file);
    }
    let ll = match gen.generate_with_gpu_arch(prog, &gpu_arch) {
        Ok(s) => s,
        Err(e) => fatal_pretty("compile", &e, src),
    };

    let default_ext = if is_wasm {
        ".wasm"
    } else if is_windows {
        ".exe"
    } else {
        ""
    };
    let mut out = opt_output(args, format!("{}{default_ext}", file_stem(file)));
    if out == "a.exe" {
        out = format!("{}{default_ext}", file_stem(file));
    }

    let stem = out.trim_end_matches(".exe").trim_end_matches(".wasm");
    if let Some(gb) = gpu_backend {
        if gb != lumenc::gpugen::GpuBackend::Cuda && lumenc::gpugen::has_gpu_kernels(prog) {
            let gpath = format!("{stem}.gpu.{}", gb.ext());
            match lumenc::gpugen::generate_gpu_code(prog, gb) {
                Ok(code) => {
                    if let Err(e) = std::fs::write(&gpath, code) {
                        fatal(&format!("error writing GPU shader/IR: {e}"));
                    }
                }
                Err(e) => fatal_pretty("compile", &e, src),
            }
        }
    }
    let ll_path = format!("{stem}.ll");
    if let Err(e) = std::fs::write(&ll_path, &ll) {
        fatal(&format!("error writing ir: {e}"));
    }

    // clang drives the whole chain: .ll -> .o, links cached lumen_rt.o / lumen_rt.bc via lld.
    let clang = lumenc::llvm::find_clang()
        .unwrap_or_else(|| fatal(&format!("error: {}", lumenc::llvm::install_hint())));
    let opt = flags.opt_for_llvm();
    let march_flag = if native {
        Some("-march=native".to_string())
    } else {
        cpu.as_ref().map(|c| format!("-march={c}"))
    };

    let pic = !is_windows && !is_wasm;
    let mut fallback_rt: Option<String> = None;
    let rt_input = if flags.sanitizers.is_empty() {
        match cached_runtime_artifact(
            &clang,
            &target,
            &opt,
            march_flag.as_deref(),
            fast_math,
            want_lto,
            pgo_gen,
            pic,
        ) {
            Ok(cached) => cached.to_string_lossy().into_owned(),
            Err(_) => {
                let rt_path = format!("{stem}_rt.c");
                if let Err(e) = std::fs::write(&rt_path, LUMEN_RUNTIME) {
                    fatal(&format!("error writing runtime: {e}"));
                }
                fallback_rt = Some(rt_path.clone());
                rt_path
            }
        }
    } else {
        let rt_path = format!("{stem}_rt.c");
        if let Err(e) = std::fs::write(&rt_path, LUMEN_RUNTIME) {
            fatal(&format!("error writing runtime: {e}"));
        }
        fallback_rt = Some(rt_path.clone());
        rt_path
    };

    let icon_obj = if is_windows {
        flags.icon.as_deref().and_then(|p| make_icon(p, stem))
    } else {
        None
    };

    // Per-module incremental object cache (.lumen_cache/<hash>.o).
    let module_input = if !flags.no_cache && flags.sanitizers.is_empty() && !want_lto && pgo_gen.is_none() && pgo_use.is_none() {
        let mut ckey = Vec::with_capacity(ll.len() + 128);
        ckey.extend_from_slice(ll.as_bytes());
        ckey.extend_from_slice(target.as_bytes());
        ckey.extend_from_slice(opt.as_bytes());
        ckey.extend_from_slice(march_flag.as_deref().unwrap_or("").as_bytes());
        ckey.extend_from_slice(if flags.debug { b"|dbg=1" } else { b"|dbg=0" });
        ckey.extend_from_slice(if fast_math { b"|fm=1" } else { b"|fm=0" });
        ckey.extend_from_slice(if pic { b"|pic=1" } else { b"|pic=0" });
        ckey.extend_from_slice(env!("CARGO_PKG_VERSION").as_bytes());
        let hex = lumenc::sha256::to_hex(&lumenc::sha256::digest(&ckey));
        let cdir = std::path::Path::new(".lumen_cache");
        let cached_obj = cdir.join(format!("{}.o", &hex[..16]));
        if cached_obj.is_file() {
            cached_obj.to_string_lossy().into_owned()
        } else if std::fs::create_dir_all(cdir).is_ok() {
            let mut ocmd = Command::new(&clang.program);
            prepend_path(&mut ocmd, clang.bin_dir.as_deref());
            ocmd.arg(format!("--target={}", lumenc::llvmgen::llvm_triple(&target)));
            for f in opt.split_whitespace() {
                ocmd.arg(f);
            }
            if pic {
                ocmd.arg("-fPIC");
            }
            if flags.debug {
                ocmd.arg("-g");
            }
            if let Some(m) = &march_flag {
                ocmd.arg(m);
            }
            if fast_math {
                ocmd.arg("-ffast-math");
            }
            ocmd.args(["-Wno-override-module", "-c", &ll_path, "-o"]);
            ocmd.arg(&cached_obj);
            if ocmd.status().is_ok_and(|s| s.success()) && cached_obj.is_file() {
                cached_obj.to_string_lossy().into_owned()
            } else {
                ll_path.clone()
            }
        } else {
            ll_path.clone()
        }
    } else {
        ll_path.clone()
    };

    let mut cmd = Command::new(&clang.program);
    prepend_path(&mut cmd, clang.bin_dir.as_deref());
    cmd.arg(format!("--target={}", lumenc::llvmgen::llvm_triple(&target)));
    for f in opt.split_whitespace() {
        cmd.arg(f);
    }
    if flags.debug {
        cmd.arg("-g");
    }
    flags.apply_sanitizer_args(&mut cmd);
    if let Some(m) = &march_flag {
        cmd.arg(m);
    }
    if fast_math {
        cmd.arg("-ffast-math");
    }
    if want_lto {
        cmd.arg("-flto=thin");
    }
    if let Some(pg) = pgo_gen {
        if pg.is_empty() {
            cmd.arg("-fprofile-instr-generate");
        } else {
            cmd.arg(format!("-fprofile-instr-generate={pg}"));
        }
    }
    if let Some(pu) = &pgo_use {
        cmd.arg(format!("-fprofile-instr-use={pu}"));
    }
    if is_windows {
        cmd.args(["-fuse-ld=lld", "-Wl,/Brepro"]);
        if windows_gui {
            cmd.arg("-Wl,/subsystem:windows");
        }
    }
    // Drop unreferenced runtime sections, and strip the symbol table from
    // builds without debug info or sanitizers, as the assembly backend does.
    // A hello-world shrinks from 1.2 MB to about 100 KB on Windows (TOOL-02).
    // MinGW and ELF linkers only; an MSVC-style link uses different flags.
    let gnu_linker = target.contains("windows-gnu") || (!is_windows && !is_darwin && !is_wasm);
    if gnu_linker {
        cmd.arg("-Wl,--gc-sections");
        if !flags.debug && flags.sanitizers.is_empty() && pgo_gen.is_none() {
            cmd.arg("-s");
        }
    }
    cmd.args(["-Wno-override-module", "-o", &out, &module_input, &rt_input]);
    if let Some(obj) = &icon_obj {
        cmd.arg(obj);
    }
    if is_windows {
        cmd.args(["-lm", "-lws2_32"]);
    } else if is_darwin || is_wasm {
        cmd.arg("-lm");
    } else {
        cmd.args(["-rdynamic", "-lm", "-lpthread", "-ldl"]);
    }
    apply_extlibs(&mut cmd, prog);
    flags.apply_link_args(&mut cmd);
    apply_native_manifest_args(&mut cmd, file);
    match cmd.status() {
        Ok(s) if s.success() => {
            if let Some(rt_path) = &fallback_rt {
                let _ = std::fs::remove_file(rt_path);
            }
            if let Some(obj) = &icon_obj {
                let _ = std::fs::remove_file(obj);
            }
            if has_flag(args, "--repro") {
                write_build_report(&out, &target, "llvm", src, args, &[&out]);
            }
            println!("built {out}  (llvm ir: {ll_path})");
        }
        Ok(s) => fatal(&format!("clang/lld failed with status {:?}", s.code())),
        Err(e) => fatal(&format!(
            "could not run clang (is the LLVM toolchain installed?): {e}"
        )),
    }
}

struct BuildFlags {
    debug: bool,
    release: bool,
    opt_level: Option<String>,
    icon: Option<String>,
    lib_dirs: Vec<String>,
    libs: Vec<String>,
    sanitizers: Vec<&'static str>,
    no_cache: bool,
}

impl BuildFlags {
    fn parse(args: &[String]) -> Self {
        let mut f = BuildFlags {
            debug: false,
            release: false,
            opt_level: None,
            icon: opt_value(args, "--icon"),
            lib_dirs: Vec::new(),
            libs: Vec::new(),
            sanitizers: Vec::new(),
            no_cache: false,
        };
        let mut i = 2usize;
        while i < args.len() {
            match args[i].as_str() {
                "-g" | "--debug" => f.debug = true,
                "--release" => f.release = true,
                "-O0" | "-O1" | "-O2" | "-O3" => f.opt_level = Some(args[i].clone()),
                "--asan" => {
                    if !f.sanitizers.contains(&"address") {
                        f.sanitizers.push("address");
                    }
                }
                "--ubsan" => {
                    if !f.sanitizers.contains(&"undefined") {
                        f.sanitizers.push("undefined");
                    }
                }
                "--tsan" => {
                    if !f.sanitizers.contains(&"thread") {
                        f.sanitizers.push("thread");
                    }
                }
                "--no-cache" => f.no_cache = true,
                "-L" => {
                    if let Some(d) = args.get(i + 1) {
                        f.lib_dirs.push(d.clone());
                    }
                    i += 1;
                }
                a if a.starts_with("-L") && a.len() > 2 => f.lib_dirs.push(a[2..].to_string()),
                "-l" => {
                    if let Some(l) = args.get(i + 1) {
                        f.libs.push(l.clone());
                    }
                    i += 1;
                }
                a if a.starts_with("-l") && a.len() > 2 => f.libs.push(a[2..].to_string()),
                _ => {}
            }
            i += 1;
        }
        f
    }

    fn opt_for_llvm(&self) -> String {
        if let Some(o) = &self.opt_level {
            return o.clone();
        }
        if self.release {
            return "-O3".into();
        }
        if self.debug {
            return "-O0".into();
        }
        std::env::var("LUMEN_LLVM_OPT").unwrap_or_else(|_| "-O3".into())
    }

    fn opt_for_gcc(&self) -> String {
        if let Some(o) = &self.opt_level {
            return o.clone();
        }
        if self.release {
            return "-O3 -flto=auto".into();
        }
        if self.debug {
            return "-O0".into();
        }
        std::env::var("LUMEN_CC_OPT").unwrap_or_else(|_| "-O3 -flto=auto".into())
    }

    fn apply_link_args(&self, cmd: &mut Command) {
        for d in &self.lib_dirs {
            cmd.arg(format!("-L{d}"));
        }
        for l in &self.libs {
            cmd.arg(format!("-l{l}"));
        }
    }

    fn apply_sanitizer_args(&self, cmd: &mut Command) {
        if !self.sanitizers.is_empty() {
            cmd.arg(format!("-fsanitize={}", self.sanitizers.join(",")));
            cmd.arg("-fno-omit-frame-pointer");
        }
    }
}

fn make_icon(icon_path: &str, stem: &str) -> Option<String> {
    let p = Path::new(icon_path);
    if !p.exists() {
        eprintln!("warning: --icon '{icon_path}' not found; building without an icon");
        return None;
    }

    let ext = p
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let ico_path: String = if ext == "ico" {
        icon_path.to_string()
    } else if ext == "png" {
        match png2ico(icon_path, stem) {
            Some(path) => path,
            None => {
                eprintln!("warning: could not read PNG '{icon_path}'; building without an icon");
                return None;
            }
        }
    } else {
        eprintln!("warning: --icon expects a .ico or .png (got '{icon_path}'); skipping");
        return None;
    };

    let abs = std::fs::canonicalize(&ico_path).unwrap_or_else(|_| ico_path.clone().into());
    let ico_str = abs
        .display()
        .to_string()
        .replace('\\', "/")
        .replace("//?/", "");
    let rc_path = format!("{stem}_icon.rc");
    let obj_path = format!("{stem}_icon.o");
    if std::fs::write(&rc_path, format!("1 ICON \"{ico_str}\"\n")).is_err() {
        eprintln!("warning: could not write resource script; building without an icon");
        return None;
    }
    // windres ships with gcc; find it the same way.
    let Some(windres) = lumenc::toolchain::find_tool("windres", Some("LUMEN_WINDRES")) else {
        eprintln!("warning: windres not found; building without an icon");
        let _ = std::fs::remove_file(&rc_path);
        return None;
    };
    let mut wcmd = Command::new(&windres.program);
    prepend_path(&mut wcmd, windres.bin_dir.as_deref());
    let status = wcmd
        .args([
            "--input",
            &rc_path,
            "--output",
            &obj_path,
            "--output-format=coff",
        ])
        .status();
    let _ = std::fs::remove_file(&rc_path);

    if ext == "png" {
        let _ = std::fs::remove_file(&ico_path);
    }
    match status {
        Ok(s) if s.success() => Some(obj_path),
        Ok(_) => {
            eprintln!("warning: windres failed; building without an icon (is it on PATH?)");
            None
        }
        Err(e) => {
            eprintln!("warning: could not run windres ({e}); building without an icon");
            None
        }
    }
}

// Wrap a PNG in a minimal single-image .ico container so windres can embed it.
// Reads width/height straight from the PNG IHDR (bytes 16..24), then writes the
// 6-byte ICONDIR + 16-byte ICONDIRENTRY header followed by the raw PNG bytes.
// Width/height >= 256 are stored as 0 per the ICO spec.
fn png2ico(png_path: &str, stem: &str) -> Option<String> {
    let png = std::fs::read(png_path).ok()?;

    if png.len() < 24 || &png[0..8] != b"\x89PNG\r\n\x1a\n" || &png[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);

    let wb = if w >= 256 { 0u8 } else { w as u8 };
    let hb = if h >= 256 { 0u8 } else { h as u8 };

    let mut ico = Vec::with_capacity(22 + png.len());

    ico.extend_from_slice(&[0, 0, 1, 0, 1, 0]);

    ico.push(wb);
    ico.push(hb);
    ico.push(0);
    ico.push(0);
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&32u16.to_le_bytes());
    ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes());
    ico.extend_from_slice(&png);

    let path = format!("{stem}_icontmp.ico");
    std::fs::write(&path, &ico).ok()?;
    Some(path)
}

fn apply_native_manifest_args(cmd: &mut Command, file: &str) {
    let start = Path::new(file).parent().unwrap_or_else(|| Path::new("."));
    let Some((dir, manifest)) = lumenc::manifest::Manifest::find_upwards(start) else {
        return;
    };
    for csrc in &manifest.native.c_sources {
        let p = dir.join(csrc);
        cmd.arg(p);
    }
    for ldir in &manifest.native.lib_dirs {
        let p = dir.join(ldir);
        cmd.arg(format!("-L{}", p.display()));
    }
    for lib in &manifest.native.link_libs {
        let clean = lib.trim_start_matches("-l");
        if !clean.is_empty() {
            cmd.arg(format!("-l{clean}"));
        }
    }
}

fn apply_extlibs(cmd: &mut Command, prog: &ast::Program) {
    for lib in collect_extlibs(prog) {
        if lib.starts_with("-L") || lib.starts_with("-l") {
            // A library named by its full path must be found when the program
            // runs too, as `lumen run` finds it.
            if let Some(dir) = lib.strip_prefix("-L").filter(|d| cfg!(unix) && d.starts_with('/')) {
                cmd.arg(format!("-Wl,-rpath,{dir}"));
            }
            cmd.arg(lib);
        } else if let Some(dll) = dll_without_import_library(cmd, prog, &lib) {
            cmd.arg(dll);
        } else {
            cmd.arg(format!("-l{lib}"));
        }
    }
}

/// Windows libraries that every MinGW toolchain has an import library for.
const COMMON_WINDOWS_LIBS: &[&str] = &[
    "advapi32", "comctl32", "comdlg32", "gdi32", "kernel32", "msvcrt", "ntdll", "ole32", "oleaut32",
    "shell32", "user32", "winmm", "ws2_32",
];

/// The DLL to link against when `from "x.dll"` has no import library: next to
/// the source file first, then in the Windows system folder. Both linkers
/// accept a DLL in place of an import library.
fn dll_without_import_library(cmd: &Command, prog: &ast::Program, lib: &str) -> Option<std::path::PathBuf> {
    let file_name = format!("{lib}.dll");
    let named_as_dll = prog
        .iter()
        .any(|item| matches!(item, ast::Item::ExternBlock(b) if b.lib.eq_ignore_ascii_case(&file_name)));
    if !cfg!(windows) || !named_as_dll || COMMON_WINDOWS_LIBS.contains(&lib.to_ascii_lowercase().as_str()) {
        return None;
    }
    let system = std::env::var_os("SystemRoot").map(|root| Path::new(&root).join("System32"));
    let dll = [Some(entry_dir(&current_file())), system]
        .into_iter()
        .flatten()
        .map(|dir| dir.join(&file_name))
        .find(|p| p.is_file())?;
    let import_names = [format!("lib{lib}.dll.a"), format!("lib{lib}.a"), format!("{lib}.lib")];
    let mut args = cmd.get_args().map(|a| a.to_string_lossy());
    while let Some(arg) = args.next() {
        let dir = match arg.strip_prefix("-L") {
            Some("") => args.next().map(|d| d.into_owned()),
            Some(dir) => Some(dir.to_string()),
            None => None,
        };
        if dir.is_some_and(|d| import_names.iter().any(|n| Path::new(&d).join(n).is_file())) {
            return None;
        }
    }
    // The compiler prints the full path of a library it can find, and only
    // the name of one it cannot.
    let toolchain_has_it = import_names.iter().any(|name| {
        Command::new(cmd.get_program())
            .arg(format!("-print-file-name={name}"))
            .output()
            .is_ok_and(|o| Path::new(String::from_utf8_lossy(&o.stdout).trim()).is_absolute())
    });
    (!toolchain_has_it).then_some(dll)
}

fn collect_extlibs(prog: &ast::Program) -> Vec<String> {
    let mut libs = Vec::new();
    for item in prog {
        if let ast::Item::ExternBlock(b) = item {
            if b.lib.contains('/') || b.lib.contains('\\') {
                let p = Path::new(&b.lib);
                if let Some(dir) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                    let ldir = format!("-L{}", dir.to_string_lossy());
                    if !libs.contains(&ldir) {
                        libs.push(ldir);
                    }
                }
                if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                    let lfile = format!("-l:{fname}");
                    if !libs.contains(&lfile) {
                        libs.push(lfile);
                    }
                }
                continue;
            }
            if b.lib.ends_with(".so") || b.lib.contains(".so.") {
                let mut stem = b.lib.as_str();
                if let Some(pos) = stem.find(".so") {
                    stem = &stem[..pos];
                }
                let flag = if let Some(rest) = stem.strip_prefix("lib") {
                    rest.to_string()
                } else {
                    format!("-l:{}", b.lib)
                };
                if !flag.is_empty() && !libs.contains(&flag) {
                    libs.push(flag);
                }
                continue;
            }
            let base = b
                .lib
                .trim_end_matches(".dll")
                .trim_end_matches(".dylib")
                .to_string();
            if !base.is_empty() && !libs.contains(&base) {
                libs.push(base);
            }
        }
    }
    libs
}

fn entry_dir(file: &str) -> std::path::PathBuf {
    Path::new(file)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

fn fatal(msg: &str) -> ! {
    if MESSAGE_FORMAT_JSON.load(Ordering::Relaxed) {
        let code = error_code_for("error", msg);
        let file = current_file();
        eprintln!(
            "{{\"code\":\"{code}\",\"kind\":\"error\",\"message\":\"{}\",\"file\":\"{}\",\"line\":null,\"column\":null}}",
            json_escape(msg),
            json_escape(&file)
        );
    } else {
        eprintln!("{msg}");
    }
    std::process::exit(1);
}

fn error_code_for(kind: &str, msg: &str) -> &'static str {
    if kind.starts_with("lex") {
        "E0001"
    } else if kind.starts_with("parse") {
        "E0002"
    } else if kind.starts_with("import") {
        "E0003"
    } else if kind.starts_with("runtime") {
        "E0006"
    } else if kind == "type"
        || msg.contains("type")
        || msg.contains("immutable")
        || msg.contains("mismatch")
        || msg.contains("undefined")
        || msg.contains("unknown")
    {
        "E0004"
    } else {
        "E0005"
    }
}

/// The location a compiler message carries: a leading `line N[, col C]:`
/// (parser) or a trailing ` (line N[, col C])` (type checker and later
/// passes). Only those two places count, so a name or string in the message
/// that happens to read "line 99" is never taken for the location.
fn find_line_col(msg: &str) -> (Option<usize>, Option<usize>) {
    fn number(s: &str) -> Option<usize> {
        let d: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
        d.parse().ok()
    }
    fn col_after(s: &str) -> Option<usize> {
        let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
        s[digits..].strip_prefix(", col ").and_then(number).filter(|&c| c > 0)
    }
    let text = msg.trim_start();
    if let Some(rest) = text.strip_prefix("line ") {
        if let Some(n) = number(rest) {
            return (Some(n), col_after(rest));
        }
    }
    if msg.trim_end().ends_with(')') {
        if let Some(i) = msg.rfind(" (line ") {
            let rest = &msg[i + 7..];
            if let Some(n) = number(rest) {
                return (Some(n), col_after(rest));
            }
        }
    }
    (None, None)
}

fn print_pretty(kind: &str, msg: &str, src: &str) {
    let msg = &lumenc::imports::demangle_message(msg);
    let (raw_line, col_no) = find_line_col(msg);
    // A line inside an imported module is encoded with its file (srcmap):
    // name that file and show its source instead of the entry file's.
    let (module_file, line_no) = match raw_line {
        Some(n) => {
            let (f, l) = lumenc::srcmap::decode(n);
            (f, Some(l))
        }
        None => (None, None),
    };
    let module_src = module_file.as_ref().and_then(|f| std::fs::read_to_string(f).ok());
    let src: &str = module_src.as_deref().unwrap_or(src);
    let mut headline = match line_no {
        Some(_) => msg
            .rfind(" (line ")
            .map(|i| &msg[..i])
            .unwrap_or(msg)
            .trim_end()
            .to_string(),
        None => msg.to_string(),
    };
    if let (Some(f), Some(raw), Some(l)) = (&module_file, raw_line, line_no) {
        let shown = display_path(f);
        headline = headline.replace(&format!("line {raw}"), &format!("{shown} line {l}"));
    }
    let code = error_code_for(kind, msg);
    if MESSAGE_FORMAT_JSON.load(Ordering::Relaxed) {
        let file = module_file.as_deref().map(display_path).unwrap_or_else(current_file);
        let line_j = line_no.map_or("null".to_string(), |n| n.to_string());
        let col_j = col_no.map_or("null".to_string(), |c| c.to_string());
        eprintln!(
            "{{\"code\":\"{code}\",\"kind\":\"{}\",\"message\":\"{}\",\"file\":\"{}\",\"line\":{line_j},\"column\":{col_j}}}",
            json_escape(kind),
            json_escape(&headline),
            json_escape(&file),
        );
        return;
    }
    let tag = if kind.is_empty() {
        format!("error[{code}]")
    } else {
        format!("{kind} error[{code}]")
    };
    eprintln!("{tag}: {headline}");
    if let (Some(f), Some(l)) = (&module_file, line_no) {
        eprintln!("  --> {}:{l}", display_path(f));
    }
    if let Some(n) = line_no {
        if let Some(text) = src.lines().nth(n - 1) {
            eprintln!("  {n:>4} | {text}");
            let pad = match col_no {
                Some(c) => c.saturating_sub(1).min(text.len()),
                None => text.len().saturating_sub(text.trim_start().len()),
            };
            eprintln!("       | {}^", " ".repeat(pad));
        } else {
            eprintln!("  (at line {n})");
        }
    }
}

/// Print a runtime error: the message, `--> path:line:column` (the entry file
/// included), the source line with a caret under the statement, and a hint for
/// common errors. The native runtime prints the same heading (`lumen_print_err_line` in lumen_rt.c).
fn print_runtime(msg: &str, line: u32, src: &str) {
    let msg = &lumenc::imports::demangle_message(msg);
    if MESSAGE_FORMAT_JSON.load(Ordering::Relaxed) {
        let msg = if line == 0 { msg.to_string() } else { format!("{msg} (line {line})") };
        return print_pretty("runtime", &msg, src);
    }
    eprintln!("runtime error[{}]: {msg}", error_code_for("runtime", msg));
    if line != 0 {
        print_runtime_location(line, src);
    }
    if let Some(help) = lumenc::hints::runtime_hint(msg) {
        eprintln!("  = help: {help}");
    }
}

fn print_runtime_location(line: u32, src: &str) {
    let (module, line) = lumenc::srcmap::decode(line as usize);
    let path = lumenc::srcmap::display_path(&module.clone().unwrap_or_else(lumenc::srcmap::entry));
    let text = match &module {
        Some(file) => lumenc::srcmap::source_text(file),
        None => Some(src.to_string()),
    };
    match text.as_deref().and_then(|t| t.lines().nth(line.saturating_sub(1))) {
        Some(text) => {
            let col = lumenc::srcmap::statement_column(text);
            eprintln!("  --> {path}:{line}:{col}");
            eprintln!("  {line:>4} | {text}");
            eprintln!("       | {}^", " ".repeat(col - 1));
        }
        None => eprintln!("  --> {path}:{line}"),
    }
}

fn fatal_pretty(kind: &str, msg: &str, src: &str) -> ! {
    print_pretty(kind, msg, src);
    std::process::exit(1);
}

/// Runtime failure with the interpreter's call frames. Native backends print a
/// native stack trace from the runtime instead.
/// `line` is the engine's encoded line number, 0 when it has none.
fn fatal_runtime(msg: &str, line: u32, src: &str, trace: &[String]) -> ! {
    print_runtime(msg, line, src);
    if !trace.is_empty() {
        eprintln!("stack trace:");
        for (i, name) in trace.iter().take(16).enumerate() {
            eprintln!("  #{i} {name}");
        }
    }
    std::process::exit(1);
}

fn fatal_compile(err: CompileError, src: &str) -> ! {
    let (kind, msg) = match &err {
        CompileError::Lex(m) => ("lex", m.clone()),
        // The type checker's errors travel as parse errors; report them as
        // type errors (E0004) without repeating the word in the headline.
        CompileError::Parse(m) => match m.strip_prefix("type error in ") {
            Some(rest) => ("type", rest.to_string()),
            None => ("parse", m.clone()),
        },
        CompileError::Import(m) => ("import", m.clone()),
    };
    fatal_pretty(kind, &msg, src);
}

/// A module path as the user would type it: relative to the working
/// directory when possible, without Windows' `\\?\` prefix.
fn display_path(p: &str) -> String {
    let p = p.strip_prefix(r"\\?\").unwrap_or(p);
    let path = std::path::Path::new(p);
    if let Ok(cwd) = std::env::current_dir() {
        let cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
        let cwd_s = cwd.to_string_lossy().to_string();
        let cwd_s = cwd_s.strip_prefix(r"\\?\").unwrap_or(&cwd_s).to_string();
        if let Ok(rel) = path.strip_prefix(&cwd_s) {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    p.replace('\\', "/")
}

fn run_source(src: &str, base_dir: &std::path::Path) {
    let optimize = std::env::var("LUMEN_NO_OPT").as_deref() != Ok("1");
    let prog = match lumenc::compile(src, base_dir, optimize) {
        Ok(p) => p,
        Err(e) => fatal_compile(e, src),
    };
    let mut interp = interp::Interp::new();
    if let Err(e) = interp.run(&prog) {
        fatal_runtime(&e, interp.current_line(), src, &interp.trace());
    }
}

fn scaffold(dir: &std::path::Path, name: &str, is_lib: bool) {
    if dir != std::path::Path::new(".") {
        if dir.exists() {
            fatal(&format!("error: '{}' already exists", dir.display()));
        }
        if let Err(e) = std::fs::create_dir_all(dir) {
            fatal(&format!("error: cannot create '{}': {e}", dir.display()));
        }
    }

    let safe_ident: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let entry_rel = if is_lib { "src/lib.lm" } else { "src/main.lm" };
    let manifest_toml = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"{name} Lumen {}\"\nlicense = \"MIT\"\nentry = \"{entry_rel}\"\n\n[dependencies]\n",
        if is_lib { "library package" } else { "application" }
    );
    let gitignore = "*.exe\n*.s\n*_rt.c\nlumen_modules/\n";

    let write = |rel: &str, contents: &str| {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                fatal(&format!("error: cannot create {}: {e}", parent.display()));
            }
        }
        if let Err(e) = std::fs::write(&p, contents) {
            fatal(&format!("error: cannot write {}: {e}", p.display()));
        }
    };

    write("lumen.toml", &manifest_toml);
    write(".gitignore", gitignore);

    if is_lib {
        let lib_lm = format!(
            "# {name} library module\n\nfn prefix_msg(who: str) -> str:\n    return \"Hello\"\n\npub fn greet(who: str) -> str:\n    return f\"{{prefix_msg(who)}}, {{who}}!\"\n"
        );
        let test_lm = format!(
            "import {safe_ident}\n\n@test\nfn test_greet():\n    assert({safe_ident}.greet(\"Lumen\") == \"Hello, Lumen!\")\n"
        );
        let example_lm = format!(
            "import {safe_ident}\n\nfn main():\n    print({safe_ident}.greet(\"world\"))\n"
        );
        let readme = format!(
            "# {name}\n\nA Lumen library package.\n\n## Test\n\n```sh\nlumen test --all-backends\n```\n\n## Usage\n\n```lumen\nimport {safe_ident}\nprint({safe_ident}.greet(\"Lumen\"))\n```\n"
        );
        write("src/lib.lm", &lib_lm);
        write(&format!("tests/{safe_ident}_test.lm"), &test_lm);
        write("examples/demo.lm", &example_lm);
        write("README.md", &readme);
    } else {
        let main_lm = format!(
            "fn greet(who: str) -> str:\n    return f\"Hello, {{who}}!\"\n\nfn main():\n    print(greet(\"{name}\"))\n"
        );
        let test_lm = "@test\nfn test_smoke():\n    assert(1 + 1 == 2)\n";
        let readme = format!(
            "# {name}\n\nRun via interpreter:\n\n```sh\nlumen run\n```\n\nRun tests:\n\n```sh\nlumen test\n```\n\nBuild native binary:\n\n```sh\nlumen build -o {name}.exe\n```\n"
        );
        write("src/main.lm", &main_lm);
        write("tests/main_test.lm", test_lm);
        write("README.md", &readme);
    }

    let kind_lbl = if is_lib { "library package" } else { "project" };
    if dir == std::path::Path::new(".") {
        println!("Initialized Lumen {kind_lbl} '{name}' in current directory.");
    } else {
        println!("Created Lumen {kind_lbl} '{name}' in {}/", dir.display());
    }
    println!(
        "Next:  {}`lumen test`",
        if dir == std::path::Path::new(".") {
            String::new()
        } else {
            format!("cd {name} && ")
        }
    );
}

fn scaffold_desktop(dir: &std::path::Path, name: &str) {
    if dir == Path::new(".") {
        let mut entries = std::fs::read_dir(dir)
            .unwrap_or_else(|e| fatal(&format!("error: cannot read current directory: {e}")));
        if entries.next().is_some() {
            fatal("error: current directory must be empty");
        }
    } else {
        if dir.exists() {
            fatal(&format!("error: '{}' already exists", dir.display()));
        }
        if let Err(e) = std::fs::create_dir_all(dir) {
            fatal(&format!("error: cannot create '{}': {e}", dir.display()));
        }
    }

    let project_dir = if dir == Path::new(".") {
        std::env::current_dir()
            .unwrap_or_else(|e| fatal(&format!("error: cannot resolve current directory: {e}")))
    } else {
        dir.to_path_buf()
    };
    let display_name = project_dir
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or(name);
    let source_name = display_name
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    let slug: String = display_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-');
    let package_name = if slug.is_empty() { "desktop-app" } else { slug };
    let app_id = format!("org.lumen.app-{package_name}");
    let source = include_str!("../../examples/desktop/main.lm").replace("Lumen Notes", &source_name);
    let linux_ui = include_str!("../../examples/desktop/linux/ui.lm")
        .replace("org.lumen.desktop.app", &app_id);
    let windows_ui = include_str!("../../examples/desktop/windows/ui.lm");
    let notes_app = include_str!("../../examples/desktop/shared/notes_app.lm")
        .replace("Lumen Notes", &source_name);
    let readme = include_str!("../templates/desktop/README.md").replace("{{name}}", display_name);
    let manifest =
        include_str!("../templates/desktop/lumen.toml").replace("{{name}}", package_name);

    let write = |rel: &str, contents: &str| {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                fatal(&format!("error: cannot create {}: {e}", parent.display()));
            }
        }
        if let Err(e) = std::fs::write(&path, contents) {
            fatal(&format!("error: cannot write {}: {e}", path.display()));
        }
    };

    write("lumen.toml", &manifest);
    write(".gitignore", "*.exe\n*.s\n*_rt.c\nlumen_modules/\n");
    write("README.md", &readme);
    write("src/main.lm", &source);
    write("src/linux/ui.lm", &linux_ui);
    write("src/windows/ui.lm", windows_ui);
    write("src/shared/notes_app.lm", &notes_app);
    write(
        "packaging/README.md",
        include_str!("../../examples/desktop/packaging/README.md"),
    );
    write(
        "packaging/linux/icon.svg",
        include_str!("../../examples/desktop/packaging/linux/icon.svg"),
    );
    write(
        "packaging/linux/lumen.desktop.in",
        include_str!("../../examples/desktop/packaging/linux/lumen.desktop.in"),
    );
    write(
        "packaging/linux/package.sh",
        include_str!("../../examples/desktop/packaging/linux/package.sh"),
    );
    write(
        "packaging/windows/package.ps1",
        include_str!("../../examples/desktop/packaging/windows/package.ps1"),
    );
    write(
        "docs/desktop-ui.md",
        include_str!("../../docs/lumen/desktop-ui.md"),
    );
    write(
        "docs/desktop-ui-audit.md",
        include_str!("../../docs/lumen/desktop-ui-audit.md"),
    );
    write(
        "docs/smoke-test.md",
        include_str!("../../examples/desktop/SMOKE_TEST.md"),
    );

    if dir == std::path::Path::new(".") {
        println!("Initialized Lumen desktop project '{display_name}' in current directory.");
    } else {
        println!(
            "Created Lumen desktop project '{name}' in {}/",
            dir.display()
        );
    }
    let build_command = if cfg!(windows) {
        format!("lumen build src/main.lm --windows-gui -o \"{display_name}.exe\"")
    } else {
        format!("lumen build src/main.lm -o \"{display_name}\"")
    };
    println!(
        "Next:  {}",
        if dir == std::path::Path::new(".") {
            build_command
        } else {
            format!("cd \"{name}\" && {build_command}")
        }
    );
}

fn host_target_triple() -> &'static str {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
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
    }
}

fn print_usage() {
    eprintln!(
        "Lumen {} - the Lumen programming language\n",
        env!("CARGO_PKG_VERSION")
    );
    eprintln!("USAGE:");
    eprintln!("  lumen run    [file.lm] [--engine vm|interp] [--allow-fallback]  run in the VM by default; VM errors are strict unless fallback is enabled (uses lumen.toml entry if omitted)");
    eprintln!(
        "  lumen build  [file.lm] [-o out] [--kind exe|cdylib|staticlib|obj|freestanding] [-g|--debug|--release|-O0..-O3] [--icon <p>] [-L dir] [-l lib] [--asan|--ubsan|--tsan] [--no-cache] [--native] [--windows-gui] [--lto] [--backend llvm|asm] [--target <t>]"
    );
    eprintln!("  lumen test   [path] [--filter <pat>] [--all-backends] [--ignored] [--jobs N] [--format text|json|junit]");
    eprintln!("  lumen bench  [path] [--filter <pat>] [--iters N]");
    eprintln!("  lumen cov    <file.lm> [--format text|json]");
    eprintln!("  lumen lint   [paths...] [--format text|json]");
    eprintln!("  lumen watch  <file.lm> [--cmd check|run|test|build] [--once]");
    eprintln!("  lumen clean                          remove target/, .lumen_cache/, and build temps");
    eprintln!("  lumen -c     \"<source>\"              run inline source");
    eprintln!("  lumen new    [--lib] [--template T] <name>  scaffold a project or library package (templates: desktop)");
    eprintln!("  lumen init   [--lib]                 scaffold a project or package in the cwd");
    eprintln!("  lumen check  [file.lm] [--message-format json]  parse + compile-check, no output");
    eprintln!("  lumen emit   [file.lm] [-g] [--backend llvm|asm] [--target <t>]  print IR or asm");
    eprintln!("  lumen fmt    [paths...] [--check] [--stdin]     format .lm sources");
    eprintln!("  lumen doc    [path] [-o d] [--format md|html] [--pub-only]  generate API docs");
    eprintln!("  lumen bindgen <hdr.h> [-o out.lm] [--lib <n>] [--prefix <p>] [-I dir] [-D mac] [--data-model lp64|llp64]  C header to FFI");
    eprintln!("  lumen add    <pkg>[@ver]|--path <d>  add a dependency to lumen.toml + install");
    eprintln!("  lumen remove <pkg...>                remove dependency from lumen.toml & lumen_modules/");
    eprintln!("  lumen install [pkg|url ...] [--locked] [--offline]  install dependencies");
    eprintln!("  lumen publish [--dry-run]            package & validate distribution");
    eprintln!("  lumen tree | audit | outdated        inspect dependency tree, hashes, and updates");
    eprintln!("  lumen search [query]                 search the package registry index.json");
    eprintln!("  lumen pkg    check [dir]             validate lumen.toml & package files + SHA-256 digests");
    eprintln!("  lumen venv   <dir>                   create an isolated package environment");
    eprintln!("  lumen update                         download + install a newer compiler (LUMEN_UPDATE_URL=owner/repo)");
    eprintln!("  lumen repl                           interactive REPL v2 (:type, :ast, :env, :load, :history, :complete)");
    eprintln!("  lumen doctor [--json]                check the native-build toolchain (gcc, windres, clang, lld, ar, lldb/gdb)");
    eprintln!("  lumen tokens | ast | decls <file.lm> debug inspection tools");
    eprintln!("  lumen version                        print the version");
}

// `lumen doctor`: report whether the native-build toolchain is reachable.
// `--json` emits the same facts for release lockfiles and CI.
fn run_doctor(args: &[String]) {
    if args.iter().skip(2).any(|a| a == "--json") {
        return run_doctor_json();
    }
    println!("Lumen {} - toolchain check ({})\n", env!("CARGO_PKG_VERSION"), host_target_triple());
    let gcc = lumenc::toolchain::find_cc();
    match &gcc {
        Some(t) => println!(
            "  gcc      found    {}  (via {})",
            t.program.display(),
            t.source
        ),
        None => println!("  gcc      missing  (optional if clang+lld are present)"),
    }
    match lumenc::toolchain::find_tool("windres", Some("LUMEN_WINDRES")) {
        Some(t) => println!(
            "  windres  found    {}  (via {})  [optional, for --icon]",
            t.program.display(),
            t.source
        ),
        None => println!("  windres  missing  (optional; only needed for --icon)"),
    }
    let clang = lumenc::llvm::find_clang();
    let lld = lumenc::llvm::find_lld();
    let ar = lumenc::llvm::find("llvm-ar", Some("LUMEN_AR"))
        .or_else(|| lumenc::toolchain::find_tool("ar", Some("LUMEN_AR")));
    let dbg = lumenc::llvm::find("lldb", Some("LUMEN_DEBUGGER"))
        .or_else(|| lumenc::toolchain::find_tool("gdb", Some("LUMEN_DEBUGGER")));
    match &clang {
        Some(t) => println!("  clang    found    {}  (via {})", t.program.display(), t.source),
        None => println!("  clang    missing  (optional; with lld, enables the LLVM backend)"),
    }
    match &lld {
        Some(t) => println!("  lld      found    {}  (via {})", t.program.display(), t.source),
        None => println!("  lld      missing  (optional; with clang, enables the LLVM backend)"),
    }
    match &ar {
        Some(t) => println!("  ar       found    {}  (via {})", t.program.display(), t.source),
        None => println!("  ar       missing  (optional; needed for --kind staticlib)"),
    }
    match &dbg {
        Some(t) => println!("  debugger found    {}  (via {})", t.program.display(), t.source),
        None => println!("  debugger missing  (optional; lldb/gdb for -g binaries)"),
    }
    let auto_llvm = if cfg!(windows) {
        clang.is_some() && lld.is_some()
    } else {
        clang.is_some()
    };
    let ok = if cfg!(windows) {
        gcc.is_some() || auto_llvm
    } else {
        auto_llvm
    };
    match std::env::var("LUMEN_BACKEND").ok().as_deref().map(str::trim) {
        Some(b @ ("llvm" | "asm" | "gcc")) => {
            println!("  backend  {}  (forced by LUMEN_BACKEND)", b);
        }
        Some(_) => println!("  note: unrecognized LUMEN_BACKEND value; backend selection is automatic"),
        None => {
            if auto_llvm {
                if cfg!(windows) {
                    println!("  backend  llvm  (auto; clang+lld found)  [asm via --backend asm]");
                } else {
                    println!("  backend  llvm  (auto; clang found)");
                }
            } else if cfg!(windows) {
                println!("  backend  asm   (auto; clang/lld missing)");
                if clang.is_none() {
                    println!(
                        "  note [E_LLVM_TOOLCHAIN_FALLBACK]: LLVM toolchain unavailable; \
                         builds use the gcc (asm) backend until clang+lld are installed"
                    );
                }
            } else {
                println!("  backend  llvm  (unavailable; install clang)");
            }
        }
    }
    println!();
    if ok {
        let ex_out = if cfg!(windows) { "file.exe" } else { "file" };
        println!("Native builds are ready: `lumen build file.lm -o {ex_out}`");
    } else if cfg!(windows) {
        println!("{}", lumenc::toolchain::install_hint());
        std::process::exit(1);
    } else {
        println!("{}", lumenc::llvm::install_hint());
        std::process::exit(1);
    }
}

fn tool_json(tool: Option<lumenc::toolchain::Tool>) -> String {
    match tool {
        Some(t) => format!(
            "{{\"path\":\"{}\",\"version\":\"{}\",\"source\":\"{}\"}}",
            json_escape(&t.program.display().to_string()),
            json_escape(&tool_version(&t.program)),
            json_escape(t.source)
        ),
        None => "null".to_string(),
    }
}

fn run_doctor_json() {
    let gcc = lumenc::toolchain::find_cc();
    let windres = lumenc::toolchain::find_tool("windres", Some("LUMEN_WINDRES"));
    let clang = lumenc::llvm::find_clang();
    let lld = lumenc::llvm::find_lld();
    let ar = lumenc::llvm::find("llvm-ar", Some("LUMEN_AR"))
        .or_else(|| lumenc::toolchain::find_tool("ar", Some("LUMEN_AR")));
    let dbg = lumenc::llvm::find("lldb", Some("LUMEN_DEBUGGER"))
        .or_else(|| lumenc::toolchain::find_tool("gdb", Some("LUMEN_DEBUGGER")));
    let auto_llvm = if cfg!(windows) {
        clang.is_some() && lld.is_some()
    } else {
        clang.is_some()
    };
    let backend = match std::env::var("LUMEN_BACKEND").ok().as_deref().map(str::trim) {
        Some(b @ ("llvm" | "asm" | "gcc")) => b.to_string(),
        _ if auto_llvm || !cfg!(windows) => "llvm".to_string(),
        _ => "asm".to_string(),
    };
    let ready = if cfg!(windows) {
        gcc.is_some() || auto_llvm
    } else {
        auto_llvm
    };
    println!("{{");
    println!("  \"schema\": 1,");
    println!("  \"compiler\": \"{}\",", env!("CARGO_PKG_VERSION"));
    println!("  \"target\": \"{}\",", host_target_triple());
    println!("  \"backend\": \"{backend}\",");
    println!("  \"ready\": {ready},");
    println!("  \"tools\": {{");
    println!("    \"gcc\": {},", tool_json(gcc));
    println!("    \"windres\": {},", tool_json(windres));
    println!("    \"clang\": {},", tool_json(clang));
    println!("    \"lld\": {},", tool_json(lld));
    println!("    \"ar\": {},", tool_json(ar));
    println!("    \"debugger\": {}", tool_json(dbg));
    println!("  }}");
    println!("}}");
    if !ready {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod run_engine_cli_tests {
    use super::*;

    fn args(rest: &[&str]) -> Vec<String> {
        std::iter::once("lumen")
            .chain(std::iter::once("run"))
            .chain(rest.iter().copied())
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn engine_flag_selects_vm_or_interpreter() {
        let vm = parse_run_engine_options(&args(&["app.lm", "--engine", "vm"]), false).unwrap();
        let interp =
            parse_run_engine_options(&args(&["app.lm", "--engine=interp"]), true).unwrap();
        assert_eq!(
            vm,
            RunEngineOptions {
                use_vm: true,
                allow_fallback: false
            }
        );
        assert_eq!(
            interp,
            RunEngineOptions {
                use_vm: false,
                allow_fallback: false
            }
        );
    }

    #[test]
    fn vm_fallback_requires_explicit_opt_in() {
        let strict = parse_run_engine_options(&args(&["app.lm", "--vm"]), true).unwrap();
        let opted_in = parse_run_engine_options(
            &args(&["app.lm", "--engine", "vm", "--allow-fallback"]),
            true,
        )
        .unwrap();
        assert!(!strict.allow_fallback);
        assert!(opted_in.allow_fallback);
        assert!(
            parse_run_engine_options(
                &args(&["app.lm", "--interp", "--allow-fallback"]),
                true
            )
            .is_err()
        );
    }

    #[test]
    fn native_execution_drops_engine_flags_from_program_arguments() {
        let command = args(&["app.lm", "--engine", "vm", "--allow-fallback", "first"]);
        assert_eq!(
            runtime_program_args(&command)
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>(),
            ["first"]
        );
    }

    #[test]
    fn fallback_notice_names_the_reason_and_interpreter() {
        let notice = vm_fallback_notice("unsupported in vm: extern C block");
        assert!(notice.contains("extern C block"));
        assert!(notice.contains("tree-walking interpreter"));
        assert!(notice.contains("--allow-fallback"));
    }
}
