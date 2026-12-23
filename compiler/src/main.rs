//! The `lumen` CLI. Parses subcommands (run, build, check, emit, repl, new,
//! tokens, ast, ...) and drives the pipeline: compile the source, then either
//! interpret it or hand the generated asm + bundled C runtime to gcc to make a
//! native .exe. Also handles project scaffolding and the --icon resource path.
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

mod cli_tools;

#[cfg(all(windows, target_arch = "x86_64"))]
#[global_allocator]
static ALLOCATOR: lumenc::small_alloc::SmallAlloc = lumenc::small_alloc::SmallAlloc;

use lumenc::exports::ExportPlan;
use lumenc::{ast, codegen, interp, lexer, CompileError};

#[path = "main/diagnostics.rs"]
mod diagnostics;
#[path = "main/scaffold.rs"]
mod scaffold;
#[path = "main/doctor.rs"]
mod doctor;
#[path = "main/link.rs"]
mod link;
#[path = "main/runtime_cache.rs"]
mod runtime_cache;
#[path = "main/run_child.rs"]
mod run_child;
#[path = "main/build_hosted.rs"]
mod build_hosted;
#[path = "main/build_freestanding.rs"]
mod build_freestanding;
use diagnostics::*;
use scaffold::*;
use doctor::*;
use link::*;
use runtime_cache::*;
use build_hosted::*;
use build_freestanding::*;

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
const LUMEN_RUNTIME: &str = lumenc::runtime_source::RUNTIME;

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

/// Creates a directory in `parent` that did not exist before and that only this
/// user can enter. The parent may be shared: a directory that is there already
/// could belong to somebody who exchanges the program inside.
fn new_private_dir(parent: &std::path::Path, name: &str) -> std::io::Result<std::path::PathBuf> {
    #[cfg(not(unix))]
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut private = std::fs::DirBuilder::new();
        private.mode(0o700);
        private
    };
    let mut attempt = 0;
    loop {
        let dir = parent.join(if attempt == 0 { name.to_string() } else { format!("{name}-{attempt}") });
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 1000 => attempt += 1,
            Err(e) => return Err(e),
        }
    }
}

/// `lumen run` for a program that starts threads: build it with the LLVM
/// backend into a temporary executable, run that with the program's
/// arguments (those after the source file, minus engine flags), and exit
/// with its status.
fn run_native_build(file: &str, args: &[String]) -> ! {
    let exe_self = std::env::current_exe().unwrap_or_else(|e| fatal(&format!("cannot find lumen: {e}")));
    let dir = new_private_dir(&std::env::temp_dir(), &format!("lumen-run-{}", std::process::id()))
        .unwrap_or_else(|e| fatal(&format!("cannot create a temporary directory: {e}")));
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
    let mut program = Command::new(&exe);
    program.args(&prog_args);
    let error = run_child::run_and_exit(program, &dir);
    fatal(&format!("cannot run native build: {error}"));
}

fn runtime_program_args(args: &[String]) -> Vec<&String> {
    let mut out = Vec::new();
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            // `--` and everything after it go to the program unchanged.
            "--" => {
                out.extend(&args[i..]);
                break;
            }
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
            "--" => break,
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

/// Room for the deepest nesting that the compiler accepts.
const COMPILER_STACK: usize = 512 * 1024 * 1024;

fn main() {
    let raw_args: Vec<String> = std::env::args().collect();
    let mut args: Vec<String> = Vec::with_capacity(raw_args.len());
    let mut i = 0;
    while i < raw_args.len() {
        // What follows `--` belongs to the program that `run` starts.
        if raw_args[i] == "--" {
            args.extend_from_slice(&raw_args[i..]);
            break;
        }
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

    if matches!(args.get(2).map(String::as_str), Some("--help" | "-h")) {
        return print_command_usage(&args[1]);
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
            let _ = lumenc::builtins::USER_ARGS.set(args.iter().skip(3).cloned().collect());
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
                // Stop at `--`, unless the file is still to come.
                if a == "--"
                    && (found_pos.is_some()
                        || !args.get(k + 1).is_some_and(|f| f.ends_with(".lm")))
                {
                    break;
                }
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
    if cmd == "run" {
        let user = runtime_program_args(&args).into_iter().cloned().collect();
        let _ = lumenc::builtins::USER_ARGS.set(user);
    }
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
    // optimizer (handy for comparing backends). A debug build without a level of
    // its own does so too: the optimizer drops lines that cannot fail.
    let has = |names: &[&str]| args.iter().any(|a| names.contains(&a.as_str()));
    let debug_build = cmd == "build"
        && has(&["-g", "--debug"])
        && !has(&["--release", "-O0", "-O1", "-O2", "-O3"]);
    let optimize = !debug_build && std::env::var("LUMEN_NO_OPT").as_deref() != Ok("1");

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
            .stack_size(COMPILER_STACK)
            .spawn(move || match lumenc::compile(&run_src, &run_base, optimize) {
                Err(e) => Err(e),
                Ok(mut prog) => {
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
                        lumenc::unset::check_program(&mut prog, lumenc::unset::Scope::Declared);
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
    let hosted = compile_target.is_some();
    let mut prog = match lumenc::compile_with_target(
        &src,
        &base_dir,
        optimize,
        ptr_size,
        compile_target,
    ) {
        Ok(p) => p,
        Err(e) => fatal_compile(e, &src),
    };
    if hosted && cmd != "ast" {
        lumenc::unset::check_program(&mut prog, lumenc::unset::Scope::All);
    }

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
                let entry = own_entry(&args);
                if let Err(e) = lumenc::freestanding::generate_ir_with_entry(&prog, &target, None, entry.as_deref()) {
                    fatal_pretty("compile (freestanding subset)", &e, &src);
                }
                println!("{file}: OK (parses and compiles)");
                return;
            }
            // Validate every lowerer that `build` could use. Previously `check`
            // ran only the asm backend, so an LLVM-only rejection was invisible
            // (P3-13). Both backends now support FFI equally.
            // They only read the program, so they run side by side.
            let (asm, llvm) = std::thread::scope(|scope| {
                let asm = std::thread::Builder::new()
                    .stack_size(COMPILER_STACK)
                    .spawn_scoped(scope, || codegen::Codegen::new().generate(&prog).err());
                let llvm = lumenc::llvmgen::LlvmGen::new().generate(&prog).err();
                let asm = match asm.map(|t| t.join()) {
                    Ok(Ok(e)) => e,
                    Ok(Err(panic)) => std::panic::resume_unwind(panic),
                    // No room for another thread.
                    Err(_) => codegen::Codegen::new().generate(&prog).err(),
                };
                (asm, llvm)
            });
            if let Some(e) = asm {
                if !e.contains("require the LLVM backend") && !e.contains("requires the LLVM backend") {
                    fatal_pretty("compile (asm backend)", &e, &src);
                }
            }
            if let Some(e) = llvm {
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
                let entry = own_entry(&args);
                match lumenc::freestanding::generate_ir_with_entry(&prog, &fs_target, dbg_f, entry.as_deref()) {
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

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().skip(3).any(|a| a == flag)
}

/// The function that `--entry` names, for an image without start code
/// (`--no-start-stub`).
fn own_entry(args: &[String]) -> Option<String> {
    opt_value(args, "--entry").filter(|_| has_flag(args, "--no-start-stub"))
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

/// The object file that holds the icon, or `None` with a warning.
fn make_icon(icon_path: &str, stem: &str) -> Option<String> {
    let object = std::fs::read(icon_path)
        .map_err(|e| e.to_string())
        .and_then(|file| lumenc::win_icon::resource_object(&file))
        .and_then(|object| {
            let path = format!("{stem}_icon.o");
            std::fs::write(&path, object).map_err(|e| format!("cannot write {path}: {e}"))?;
            Ok(path)
        });
    object
        .map_err(|e| eprintln!("warning: --icon '{icon_path}': {e}; building without an icon"))
        .ok()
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

fn entry_dir(file: &str) -> std::path::PathBuf {
    Path::new(file)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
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

const USAGE: &[&str] = &[
    "USAGE:",
    "  lumen run    [file.lm] [--engine vm|interp] [--allow-fallback]  run in the VM by default; VM errors are strict unless fallback is enabled (uses lumen.toml entry if omitted)",
    "  lumen build  [file.lm] [-o out] [--kind exe|cdylib|staticlib|obj|freestanding] [-g|--debug|--release|-O0..-O3] [--icon <p>] [-L dir] [-l lib] [--asan|--ubsan|--tsan] [--no-cache] [--native] [--windows-gui] [--lto] [--backend llvm|asm] [--target <t>]",
    "  lumen test   [path] [--filter <pat>] [--all-backends] [--ignored] [--jobs N] [--format text|json|junit]",
    "  lumen bench  [path] [--filter <pat>] [--iters N]",
    "  lumen cov    <file.lm> [--format text|json]",
    "  lumen lint   [paths...] [--format text|json]",
    "  lumen watch  <file.lm> [--cmd check|run|test|build] [--once]",
    "  lumen clean                          remove target/, .lumen_cache/, and build temps",
    "  lumen -c     \"<source>\"              run inline source",
    "  lumen new    [--lib] [--template T] <name>  scaffold a project or library package (templates: desktop)",
    "  lumen init   [--lib]                 scaffold a project or package in the cwd",
    "  lumen check  [file.lm] [--message-format json]  parse + compile-check, no output",
    "  lumen emit   [file.lm] [-g] [--backend llvm|asm] [--target <t>]  print IR or asm",
    "  lumen fmt    [paths...] [--check] [--stdin]     format .lm sources",
    "  lumen doc    [path] [-o d] [--format md|html] [--pub-only]  generate API docs",
    "  lumen doc    <module>[.<function>]   what a library function does",
    "  lumen bindgen <hdr.h> [-o out.lm] [--lib <n>] [--prefix <p>] [-I dir] [-D mac] [--data-model lp64|llp64]  C header to FFI",
    "  lumen add    <pkg>[@ver]|--path <d>  add a dependency to lumen.toml + install",
    "  lumen remove <pkg...>                remove dependency from lumen.toml & lumen_modules/",
    "  lumen install [pkg|url ...] [--locked] [--offline]  install dependencies",
    "  lumen publish [--dry-run]            package & validate distribution",
    "  lumen tree | audit | outdated        inspect dependency tree, hashes, and updates",
    "  lumen search [query]                 search the package registry index.json",
    "  lumen pkg    check [dir]             validate lumen.toml & package files + SHA-256 digests",
    "  lumen venv   <dir>                   create an isolated package environment",
    "  lumen update                         download + install a newer compiler (LUMEN_UPDATE_URL=owner/repo)",
    "  lumen repl                           interactive REPL v2 (:type, :ast, :env, :load, :history, :complete)",
    "  lumen doctor [--json]                check the native-build toolchain (gcc, clang, lld, ar, lldb/gdb)",
    "  lumen tokens | ast | decls <file.lm> debug inspection tools",
    "  lumen version                        print the version",
];

fn print_usage() {
    eprintln!("Lumen {} - the Lumen programming language\n", env!("CARGO_PKG_VERSION"));
    eprintln!("{}", USAGE.join("\n"));
}

/// `lumen <command> --help`.
fn print_command_usage(command: &str) {
    let start = format!("  lumen {command} ");
    let lines: Vec<&str> = USAGE.iter().copied().filter(|l| l.starts_with(&start)).collect();
    if lines.is_empty() {
        return print_usage();
    }
    println!("USAGE:\n{}", lines.join("\n"));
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
    fn a_native_run_never_uses_a_directory_that_was_there_before() {
        let parent = std::env::temp_dir().join(format!("lumen-private-dir-{}", std::process::id()));
        std::fs::create_dir_all(parent.join("run")).unwrap();
        let dir = super::new_private_dir(&parent, "run").unwrap();
        assert_eq!(dir, parent.join("run-1"));
        assert!(dir.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        }
        assert!(super::new_private_dir(&parent.join("missing"), "run").is_err());
        std::fs::remove_dir_all(&parent).unwrap();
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
    fn flags_after_two_dashes_belong_to_the_program() {
        let command = args(&["app.lm", "--vm", "--", "--interp", "--engine=x"]);
        assert!(parse_run_engine_options(&command, false).unwrap().use_vm);
        assert_eq!(
            runtime_program_args(&command)
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>(),
            ["--", "--interp", "--engine=x"]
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
