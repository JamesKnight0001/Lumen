//! The `lumen` CLI. Parses subcommands (run, build, check, emit, repl, new,
//! tokens, ast, ...) and drives the pipeline: compile the source, then either
//! interpret it or hand the generated asm + bundled C runtime to gcc to make a
//! native executable. Also handles project scaffolding and the --icon resource path.
use std::path::Path;
use std::process::Command;

use lumenc::exports::ExportPlan;
use lumenc::hosted_target::HostedTarget;
use lumenc::{ast, codegen, interp, lexer, CompileError};

// The C runtime is baked into the binary at compile time; `build` writes it out
// next to the generated asm so gcc can compile and link both together.
const LUMEN_RUNTIME: &str = include_str!("../runtime/lumen_rt.c");

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        print_usage();
        std::process::exit(2);
    }

    match args[1].as_str() {
        "repl" => return run_repl(),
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

        "test" => return run_tests_cmd(&args[2..]),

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

    let mut args = args;
    if matches!(
        args.get(1).map(String::as_str),
        Some("run" | "check" | "build" | "emit" | "ast")
    ) {
        if args.get(1).map(String::as_str) == Some("run")
            && args.get(2).is_some_and(|a| a.starts_with('-'))
        {
            if let Some(pos) = args[2..].iter().position(|a| !a.starts_with('-')) {
                let file_arg = args.remove(2 + pos);
                args.insert(2, file_arg);
            }
        }
        let missing_file = args.get(2).map(|a| a.starts_with('-')).unwrap_or(true);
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
        let use_vm =
            args.iter().any(|a| a == "--vm") || std::env::var("LUMEN_VM").as_deref() == Ok("1");
        let vm_strict = std::env::var("LUMEN_VM_STRICT").as_deref() == Ok("1");
        let run_src = src.clone();
        let run_base = base_dir.clone();
        let result = std::thread::Builder::new()
            .stack_size(512 * 1024 * 1024)
            .spawn(
                move || match lumenc::compile(&run_src, &run_base, optimize) {
                    Err(e) => Err(e),
                    Ok(prog) => {
                        if use_vm {
                            match lumenc::vm::run(&prog) {
                                Ok(()) => return Ok((Ok(()), 0, Vec::new())),
                                Err(ref e) if !vm_strict && e.starts_with("unsupported in vm:") => {
                                }
                                Err(e) => return Ok((Err(e), 0, Vec::new())),
                            }
                        }
                        let mut it = interp::Interp::new();
                        let r = it.run(&prog);
                        Ok((r, it.current_line(), it.trace()))
                    }
                },
            )
            .expect("spawn interp thread")
            .join()
            .expect("interp thread panicked");
        match result {
            Err(e) => fatal_compile(e, &src),
            Ok((Err(e), line, trace)) => {
                if line != 0 {
                    fatal_runtime(&format!("{e} (line {line})"), &src, &trace);
                }
                fatal_runtime(&e, &src, &trace);
            }
            Ok(_) => {}
        }
        return;
    }

    let kind = build_kind(&args);
    let ptr_size = if kind == BuildKind::Freestanding
        && opt_value(&args, "--target")
            .as_deref()
            .unwrap_or(lumenc::freestanding::TARGET)
            == lumenc::freestanding::TARGET
    {
        4
    } else {
        8
    };
    let compile_target = if kind == BuildKind::Freestanding {
        None
    } else {
        Some(selected_hosted_target(&args))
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
            if HostedTarget::host().is_none() && kind != BuildKind::Freestanding {
                fatal("error: hosted native builds are supported on x86-64 GNU/Linux and x86-64 Windows only");
            }
            let target = if kind == BuildKind::Freestanding {
                None
            } else {
                Some(selected_hosted_target(&args))
            };
            if target.is_some_and(|target| target.is_linux())
                && !matches!(kind, BuildKind::Exe | BuildKind::Freestanding)
            {
                fatal("error: Linux hosted library and object outputs are unavailable until their public C ABI is verified");
            }
            if matches!(
                kind,
                BuildKind::Cdylib | BuildKind::Staticlib | BuildKind::Obj
            ) {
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
            let target = target.unwrap_or_else(|| HostedTarget::host().unwrap());
            if target == HostedTarget::WindowsGnuX64 {
                if let Err(e) = codegen::Codegen::new().generate(&prog) {
                    if !e.contains("require the LLVM backend")
                        && !e.contains("requires the LLVM backend")
                    {
                        fatal_pretty("compile (asm backend)", &e, &src);
                    }
                }
            }
            if let Err(e) = lumenc::llvmgen::LlvmGen::new_for_target(target).generate(&prog) {
                fatal_pretty("compile (llvm backend)", &e, &src);
            }
            println!("{file}: OK (parses and compiles)");
        }
        "emit" => {
            let emit_kind = build_kind(&args);
            if emit_kind == BuildKind::Obj {
                if cfg!(target_os = "linux") {
                    fatal("error: hosted object output is currently supported on Windows only");
                }
                let target = selected_hosted_target(&args);
                let llvm = choose_backend(&prog, &args, target);
                build_obj(&prog, file, &src, &args, llvm);
            } else if emit_kind == BuildKind::Freestanding {
                let target = opt_value(&args, "--target")
                    .unwrap_or_else(|| lumenc::freestanding::TARGET.into());
                match lumenc::freestanding::generate_ir_for_target(&prog, &target) {
                    Ok(ir) => println!("{ir}"),
                    Err(e) => fatal_pretty("compile", &e, &src),
                }
            } else {
                if cfg!(target_os = "linux") {
                    fatal("error: hosted assembly output uses the Windows x64 ABI and is unavailable on Linux; build with --backend llvm and inspect the generated .ll file");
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

fn hosted_target() -> &'static str {
    HostedTarget::host()
        .map(HostedTarget::cli_triple)
        .unwrap_or("unsupported")
}

fn selected_hosted_target(args: &[String]) -> HostedTarget {
    let host = HostedTarget::host().unwrap_or_else(|| {
        fatal(
            "error: hosted native builds are supported on x86-64 GNU/Linux and x86-64 Windows only",
        )
    });
    let Some(requested) = opt_value(args, "--target") else {
        return host;
    };
    let target = HostedTarget::parse(&requested).unwrap_or_else(|| {
        fatal(&format!(
            "error: unsupported hosted target '{requested}' (expected x86_64-unknown-linux-gnu or x86_64-pc-windows-gnu)"
        ))
    });
    if target != host && !target.cross_supported_from_host() {
        fatal(&format!(
            "error: cross target '{}' is not supported from this host; supported host target: {}",
            target.cli_triple(),
            host.cli_triple()
        ));
    }
    target
}

/// Backend selector. LLVM is the default (emits IR, links via clang+lld); if the
/// LLVM toolchain isn't installed we fall back to the asm+gcc backend. Override
/// either way: LUMEN_BACKEND=llvm|asm (or gcc), or --backend <x>.
fn choose_backend(_prog: &ast::Program, args: &[String], target: HostedTarget) -> bool {
    let pick = backend_choice(args);
    if target.is_linux() && matches!(pick.as_deref(), Some("asm") | Some("gcc")) {
        fatal("error: the assembly backend uses the Windows x64 ABI and is unavailable on Linux; use --backend llvm");
    }
    if Some(target) != HostedTarget::host() && matches!(pick.as_deref(), Some("asm") | Some("gcc"))
    {
        fatal("error: cross-target hosted builds require --backend llvm");
    }
    match pick.as_deref() {
        Some("llvm") => true,
        Some("asm") | Some("gcc") => false,
        _ => {
            let ok = lumenc::llvm::find_clang().is_some() && lumenc::llvm::find_lld().is_some();
            if !ok {
                if cfg!(target_os = "linux") {
                    fatal(&format!(
                        "error: Linux native builds require Clang and LLD. {}",
                        lumenc::llvm::install_hint()
                    ));
                }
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

fn build(prog: &ast::Program, file: &str, src: &str, args: &[String]) {
    let kind = build_kind(args);
    if kind == BuildKind::Freestanding {
        return build_freestanding(prog, file, src, args);
    }
    let target = selected_hosted_target(args);
    if target.is_linux() && kind != BuildKind::Exe {
        fatal("error: Linux hosted builds currently support executables only; C library and object output stays disabled until the System V C ABI has been verified");
    }
    if Some(target) != HostedTarget::host() && kind != BuildKind::Exe {
        fatal("error: cross-target hosted builds currently support executables only");
    }
    let use_llvm = choose_backend(prog, args, target);

    match kind {
        BuildKind::Cdylib => return build_cdylib(prog, file, src, args, use_llvm),
        BuildKind::Staticlib => return build_staticlib(prog, file, src, args, use_llvm),
        BuildKind::Obj => return build_obj(prog, file, src, args, use_llvm),
        BuildKind::Exe | BuildKind::Freestanding => {}
    }

    if use_llvm {
        return build_llvm(prog, file, src, args, target);
    }

    let asm = match codegen::Codegen::new().generate(prog) {
        Ok(a) => a,
        Err(e) => fatal_pretty("compile", &e, src),
    };

    let suffix = if cfg!(windows) { ".exe" } else { "" };
    let mut out = format!(
        "{}{suffix}",
        Path::new(file).file_stem().unwrap().to_string_lossy()
    );
    let mut icon: Option<String> = None;
    let mut native = false; // --native: add -march=native (non-portable, this box)
    let windows_gui = target == HostedTarget::WindowsGnuX64 && has_flag(args, "--windows-gui");
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "-o" if i + 1 < args.len() => {
                out = args[i + 1].clone();
                i += 2;
            }
            "--icon" if i + 1 < args.len() => {
                icon = Some(args[i + 1].clone());
                i += 2;
            }
            "--native" => {
                native = true;
                i += 1;
            }
            "--windows-gui" => i += 1,
            "--repro" => i += 1,
            "--backend" => {
                i += 2; // consume "--backend <x>" (already handled by backend_choice)
            }
            a if a.starts_with("--backend=") => {
                i += 1;
            }
            "--kind" => {
                i += 2; // consumed by build_kind
            }
            a if a.starts_with("--kind=") => {
                i += 1;
            }
            "--target" => {
                i += 2; // consumed by selected_hosted_target
            }
            a if a.starts_with("--target=") => {
                i += 1;
            }
            other => {
                eprintln!("warning: ignoring unknown build flag '{other}'");
                i += 1;
            }
        }
    }

    let stem = if cfg!(windows) {
        out.trim_end_matches(".exe")
    } else {
        out.as_str()
    };
    let asm_path = format!("{stem}.s");
    if let Err(e) = std::fs::write(&asm_path, &asm) {
        fatal(&format!("error writing asm: {e}"));
    }
    let rt_path = format!("{stem}_rt.c");
    if let Err(e) = std::fs::write(&rt_path, LUMEN_RUNTIME) {
        fatal(&format!("error writing runtime: {e}"));
    }

    let icon_obj = icon.as_deref().and_then(|p| make_icon(p, stem));

    // Find gcc ourselves (env override / PATH / known roots) so builds work from
    // a fresh shell with no MinGW on PATH. -ffunction-sections + --gc-sections
    // drop unused code; extern blocks add their own -l flags below.
    let cc = lumenc::toolchain::find_cc()
        .unwrap_or_else(|| fatal(&format!("error: {}", lumenc::toolchain::install_hint())));
    let mut cmd = Command::new(&cc.program);
    // Put gcc's own bin on the child PATH so it finds its as/ld.
    prepend_path(&mut cmd, cc.bin_dir.as_deref());
    // Opt level: -O3 -flto by default; LUMEN_CC_OPT overrides (e.g. "-O2" or
    // "-O0 -g"). --native or LUMEN_MARCH=native adds -march=native, which bakes
    // in this box's ISA (faster, non-portable), so it stays opt-in.
    let opt = std::env::var("LUMEN_CC_OPT").unwrap_or_else(|_| "-O3 -flto".into());
    let want_native = native || std::env::var("LUMEN_MARCH").as_deref() == Ok("native");
    for f in opt.split_whitespace() {
        cmd.arg(f);
    }
    if want_native {
        cmd.arg("-march=native");
    }
    cmd.args([
        "-s",
        "-ffunction-sections",
        "-fdata-sections",
        "-Wl,--gc-sections",
        "-o",
        &out,
        &asm_path,
        &rt_path,
        "-lm",
    ]);
    if cfg!(windows) {
        cmd.arg("-lws2_32");
    }
    if windows_gui {
        cmd.arg("-Wl,/subsystem:windows");
    }
    if let Some(obj) = &icon_obj {
        cmd.arg(obj);
    }
    for lib in collect_extlib_args(prog, target) {
        cmd.arg(lib);
    }
    apply_native_manifest_args(&mut cmd, file);
    match cmd.status() {
        Ok(s) if s.success() => {
            let _ = std::fs::remove_file(&rt_path);
            if let Some(obj) = &icon_obj {
                let _ = std::fs::remove_file(obj);
            }
            if has_flag(args, "--repro") {
                write_build_report(&out, hosted_target(), "asm", src, args, &[&out, &asm_path]);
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

/// Build a Windows DLL with an explicit, scalar C ABI. Both backends emit the
/// same public wrapper contract; only the hidden internal implementation differs.
fn build_cdylib(prog: &ast::Program, file: &str, src: &str, args: &[String], use_llvm: bool) {
    let exports = match ExportPlan::from_program(prog) {
        Ok(p) => p,
        Err(e) => fatal(&format!("error: {e}")),
    };
    if exports.is_empty() {
        fatal("error: --kind cdylib requires at least one `export fn` (nothing would be callable)");
    }

    let mut out = format!(
        "{}.dll",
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
            "--kind" => i += 2,
            a if a.starts_with("--kind=") => i += 1,
            "--backend" => i += 2,
            a if a.starts_with("--backend=") => i += 1,
            "--native" => {
                native = true;
                i += 1;
            }
            "--repro" => i += 1,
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
        out.push_str(".dll");
    } else if !out.to_ascii_lowercase().ends_with(".dll") {
        fatal("error: cdylib output must end in .dll");
    }
    let stem = out[..out.len() - 4].to_string();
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

    if let Err(e) = std::fs::write(&def_path, exports.def_file(&lib_name)) {
        fatal(&format!("error writing .def: {e}"));
    }
    if let Err(e) = std::fs::write(&header_path, exports.c_header(&lib_name)) {
        fatal(&format!("error writing header: {e}"));
    }
    if let Err(e) = std::fs::write(&extern_path, exports.emit_lumen_extern(&lib_name)) {
        fatal(&format!("error writing .extern.lm: {e}"));
    }
    let want_lto = has_flag(args, "--lto");
    let cpu = opt_value(args, "--cpu");
    let fast_math = has_flag(args, "--fast-math");
    let mut temp_rt_path: Option<String> = None;

    let mut command = if use_llvm {
        let ll = match lumenc::llvmgen::LlvmGen::new().generate_cdylib(prog, &exports) {
            Ok(s) => s,
            Err(e) => fatal_pretty("compile", &e, src),
        };
        let ll_path = format!("{stem}.ll");
        if let Err(e) = std::fs::write(&ll_path, &ll) {
            fatal(&format!("error writing ir: {e}"));
        }
        let clang = lumenc::llvm::find_clang()
            .unwrap_or_else(|| fatal(&format!("error: {}", lumenc::llvm::install_hint())));
        let opt = std::env::var("LUMEN_LLVM_OPT").unwrap_or_else(|_| "-O3".into());
        let march_flag = if native || std::env::var("LUMEN_MARCH").as_deref() == Ok("native") {
            Some("-march=native".to_string())
        } else {
            cpu.as_ref().map(|c| format!("-march={c}"))
        };
        let rt_input = match cached_runtime_artifact(
            &clang,
            &opt,
            march_flag.as_deref(),
            fast_math,
            want_lto,
            None,
            HostedTarget::host().unwrap(),
        ) {
            Ok(cached) => cached.to_string_lossy().into_owned(),
            Err(_) => {
                if let Err(e) = std::fs::write(&rt_path, LUMEN_RUNTIME) {
                    fatal(&format!("error writing runtime: {e}"));
                }
                temp_rt_path = Some(rt_path.clone());
                rt_path.clone()
            }
        };
        let mut cmd = Command::new(&clang.program);
        prepend_path(&mut cmd, clang.bin_dir.as_deref());
        for f in opt.split_whitespace() {
            cmd.arg(f);
        }
        if let Some(m) = &march_flag {
            cmd.arg(m);
        }
        if fast_math {
            cmd.arg("-ffast-math");
        }
        if want_lto {
            cmd.arg("-flto=thin");
        }
        cmd.args([
            "-shared",
            "-fuse-ld=lld",
            // Content-derived PE metadata: the default RSDS GUID/hash includes
            // a random/time seed, which would defeat byte-reproducible DLLs.
            "-Wl,/Brepro",
            "-Wno-override-module",
            "-o",
            &out,
            &ll_path,
            &rt_input,
            &def_path,
            "-lm",
            "-lws2_32",
        ]);
        println!("dll: llvm backend ({ll_path})");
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
        let opt = std::env::var("LUMEN_CC_OPT").unwrap_or_else(|_| "-O3 -flto".into());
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

    command.arg(format!("-Wl,--out-implib={implib_path}"));
    for lib in collect_extlib_args(prog, HostedTarget::host().unwrap()) {
        command.arg(lib);
    }
    apply_native_manifest_args(&mut command, file);

    match command.status() {
        Ok(s) if s.success() => {
            if let Some(p) = &temp_rt_path {
                let _ = std::fs::remove_file(p);
            }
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
            if has_flag(args, "--repro") {
                write_build_report(
                    &out,
                    "x86_64-pc-windows-gnu",
                    if use_llvm { "llvm" } else { "asm" },
                    src,
                    args,
                    &[&out, &header_path, &def_path],
                );
            }
            println!(
                "built {out}  (ABI v{}; header: {header_path}; import library: {implib_path}; exports: {})",
                lumenc::exports::ABI_VERSION,
                exports.public_names().collect::<Vec<_>>().join(", ")
            );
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
    Path::new(path)
        .with_extension(ext)
        .to_string_lossy()
        .into_owned()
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
) -> Result<(), String> {
    let _ = src;
    if use_llvm {
        let ll = lumenc::llvmgen::LlvmGen::new().generate_cdylib(prog, exports)?;
        let ll_path = replace_ext(obj_path, "ll");
        std::fs::write(&ll_path, &ll).map_err(|e| format!("error writing ir: {e}"))?;
        let clang =
            lumenc::llvm::find_clang().ok_or_else(|| lumenc::llvm::install_hint().to_string())?;
        let mut cmd = Command::new(&clang.program);
        prepend_path(&mut cmd, clang.bin_dir.as_deref());
        let opt = std::env::var("LUMEN_LLVM_OPT").unwrap_or_else(|_| "-O3".into());
        for f in opt.split_whitespace() {
            cmd.arg(f);
        }
        cmd.args(["-c", "-Wno-override-module", "-o", obj_path, &ll_path]);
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
fn compile_runtime_object(stem: &str, use_llvm: bool) -> Result<String, String> {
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
            for arch in ["x86_64-pc-windows-gnu", "x86_64-pc-windows-msvc"] {
                let p = e
                    .path()
                    .join("lib/rustlib")
                    .join(arch)
                    .join("bin/rust-lld.exe");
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
        art_json.push(format!("\"{}\":\"{}\"", json_escape(a), sha_file(a)));
    }
    let mut tools = Vec::new();
    if let Some(c) = lumenc::llvm::find_clang() {
        tools.push(format!(
            "\"clang\":\"{}\"",
            json_escape(&tool_version(&c.program))
        ));
        tools.push(format!(
            "\"clang_path\":\"{}\"",
            json_escape(&c.program.display().to_string())
        ));
    }
    if let Some(g) = lumenc::toolchain::find_cc() {
        tools.push(format!(
            "\"gcc\":\"{}\"",
            json_escape(&tool_version(&g.program))
        ));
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
        let is_generic = stem.eq_ignore_ascii_case("lld") || stem.eq_ignore_ascii_case("rust-lld");
        return Some((p, is_generic));
    }
    None
}

/// Bare-metal freestanding image (`i686-unknown-none` / `x86_64-unknown-none` / `aarch64-unknown-none` ELF),
/// native Windows kernel driver (`x86_64-pc-windows-msvc` `.sys`), or UEFI application (`x86_64-unknown-uefi` `.efi`).
fn build_freestanding(prog: &ast::Program, file: &str, src: &str, args: &[String]) {
    if matches!(backend_choice(args).as_deref(), Some("asm") | Some("gcc")) {
        fatal("error: --kind freestanding uses LLVM IR only; remove --backend asm");
    }
    let target = opt_value(args, "--target").unwrap_or_else(|| lumenc::freestanding::TARGET.into());
    if !lumenc::freestanding::is_supported_target(&target) {
        fatal(&format!(
            "error: unsupported freestanding target '{target}' (supported: {}, {}, {}, {}, {})",
            lumenc::freestanding::TARGET,
            lumenc::freestanding::TARGET_X86_64,
            lumenc::freestanding::TARGET_AARCH64,
            lumenc::freestanding::TARGET_WIN_DRIVER,
            lumenc::freestanding::TARGET_UEFI
        ));
    }

    let extra_libs = opt_values(args, "--link-lib");
    let extra_lib_paths = opt_values(args, "--lib-path");
    let custom_entry = opt_value(args, "--entry");
    let no_red_zone = has_flag(args, "--no-red-zone");
    let no_simd = has_flag(args, "--no-simd");
    let mcmodel_kernel = opt_value(args, "--mcmodel").as_deref() == Some("kernel")
        || has_flag(args, "--mcmodel=kernel");

    if target == lumenc::freestanding::TARGET_WIN_DRIVER
        || target == lumenc::freestanding::TARGET_UEFI
    {
        let is_uefi = target == lumenc::freestanding::TARGET_UEFI;
        let def_ext = if is_uefi { "efi" } else { "sys" };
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
        let ir = match lumenc::freestanding::generate_ir_for_target(prog, &target) {
            Ok(ir) => ir,
            Err(e) => fatal_pretty("compile", &e, src),
        };
        let ir_path = format!("{stem}.ll");
        let obj_path = format!("{stem}.obj");
        if let Err(e) = std::fs::write(&ir_path, &ir) {
            fatal(&format!("error writing IR: {e}"));
        }

        let clang = lumenc::llvm::find_clang()
            .unwrap_or_else(|| fatal(&format!("error: {}", lumenc::llvm::install_hint())));
        let mut ccmd = Command::new(&clang.program);
        prepend_path(&mut ccmd, clang.bin_dir.as_deref());
        ccmd.args([
            &format!("--target={target}"),
            "-ffreestanding",
            "-fno-stack-protector",
            "-mno-stack-arg-probe",
            "-fno-builtin",
            "-O2",
        ]);
        if no_red_zone {
            ccmd.arg("-mno-red-zone");
        }
        if no_simd {
            ccmd.args(["-mno-sse", "-mno-sse2", "-mno-avx", "-mno-avx2"]);
        }
        if mcmodel_kernel {
            ccmd.arg("-mcmodel=kernel");
        }
        ccmd.args(["-c", "-o", &obj_path, &ir_path]);
        match ccmd.output() {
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
        let mut lcmd = Command::new(&linker);
        if is_generic {
            lcmd.args(["-flavor", "link"]);
        }
        if is_uefi {
            let entry = custom_entry.as_deref().unwrap_or("efi_main");
            lcmd.args([
                "/SUBSYSTEM:EFI_APPLICATION",
                &format!("/ENTRY:{entry}"),
                "/NODEFAULTLIB",
                "/MACHINE:X64",
                "/Brepro",
            ]);
        } else {
            let entry = custom_entry.as_deref().unwrap_or("DriverEntry");
            lcmd.args([
                "/DRIVER",
                "/SUBSYSTEM:NATIVE",
                &format!("/ENTRY:{entry}"),
                "/NODEFAULTLIB",
                "/MACHINE:X64",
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

    let ir = match lumenc::freestanding::generate_ir_for_target(prog, &target) {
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
            lumenc::freestanding::TARGET_X86_64 => lumenc::freestanding::linker_script_x86_64(),
            lumenc::freestanding::TARGET_AARCH64 => lumenc::freestanding::linker_script_aarch64(),
            _ => lumenc::freestanding::linker_script(),
        };
        if let Err(e) = std::fs::write(&p, ld_src) {
            fatal(&format!("error writing linker script: {e}"));
        }
        p
    };

    let clang = if target == lumenc::freestanding::TARGET_AARCH64 {
        lumenc::llvm::find_clang_for_target("aarch64")
    } else {
        lumenc::llvm::find_clang()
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
    if target == lumenc::freestanding::TARGET_X86_64
        && (no_red_zone || !has_flag(args, "--red-zone"))
    {
        ccmd.arg("-mno-red-zone");
    }
    if mcmodel_kernel {
        ccmd.arg("-mcmodel=kernel");
    }
    if no_simd {
        if target == lumenc::freestanding::TARGET_AARCH64 {
            ccmd.arg("-mgeneral-regs-only");
        } else {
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
            lumenc::freestanding::TARGET_X86_64 => lumenc::freestanding::start_asm_x86_64(),
            lumenc::freestanding::TARGET_AARCH64 => lumenc::freestanding::start_asm_aarch64(),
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
        _ => "elf_i386",
    };
    let wrap_qemu64 = target == lumenc::freestanding::TARGET_X86_64 && !no_start_stub;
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
        write_build_report(&out, &target, "llvm", src, args, &[&out, &ir_path]);
    }
    println!("built {out}  (freestanding {target}: no runtime, no libc, no GC; IR: {ir_path})");
}

/// Embeddable static library: library-mode object + runtime object in a `.a`.
fn build_staticlib(prog: &ast::Program, file: &str, src: &str, args: &[String], use_llvm: bool) {
    let exports = match ExportPlan::from_program(prog) {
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
    if let Err(e) = compile_lib_object(prog, src, &obj, use_llvm, &exports) {
        fatal_pretty("compile", &e, src);
    }
    let rt = match compile_runtime_object(&stem, use_llvm) {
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
                    "x86_64-pc-windows-gnu",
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
fn build_obj(prog: &ast::Program, file: &str, src: &str, args: &[String], use_llvm: bool) {
    let exports = match ExportPlan::from_program(prog) {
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
    if let Err(e) = compile_lib_object(prog, src, &out, use_llvm, &exports) {
        fatal_pretty("compile", &e, src);
    }
    if has_flag(args, "--repro") {
        write_build_report(
            &out,
            "x86_64-pc-windows-gnu",
            if use_llvm { "llvm" } else { "asm" },
            src,
            args,
            &[&out],
        );
    }
    println!("built {out}  (relocatable object; link with the Lumen runtime)");
}

fn rt_cache_dir() -> std::path::PathBuf {
    if cfg!(windows) {
        if let Ok(v) = std::env::var("LOCALAPPDATA") {
            if !v.trim().is_empty() {
                return std::path::PathBuf::from(v)
                    .join("Lumen")
                    .join("cache")
                    .join("rt");
            }
        }
    }
    if cfg!(target_os = "linux") {
        if let Some(v) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            return std::path::PathBuf::from(v).join("lumen").join("rt");
        }
        if let Some(v) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return std::path::PathBuf::from(v)
                .join(".cache")
                .join("lumen")
                .join("rt");
        }
    }
    std::env::temp_dir().join("lumen_rt_cache")
}

fn cached_runtime_artifact(
    clang: &lumenc::toolchain::Tool,
    opt: &str,
    march_flag: Option<&str>,
    fast_math: bool,
    want_lto: bool,
    pgo_gen: Option<&str>,
    target: HostedTarget,
) -> Result<std::path::PathBuf, String> {
    if std::env::var("LUMEN_NO_RT_CACHE").as_deref() == Ok("1") {
        return Err("cache disabled".into());
    }
    let ver = tool_version(&clang.program);
    let mut key_buf = Vec::with_capacity(LUMEN_RUNTIME.len() + 256);
    key_buf.extend_from_slice(LUMEN_RUNTIME.as_bytes());
    key_buf.extend_from_slice(b"|target=");
    key_buf.extend_from_slice(target.cli_triple().as_bytes());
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

    let hex = lumenc::sha256::to_hex(&lumenc::sha256::digest(&key_buf));
    let dir = rt_cache_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create rt cache dir: {e}"))?;
    let ext = if want_lto { "bc" } else { "o" };
    let artifact_path = dir.join(format!("lumen_rt-{}.{ext}", &hex[..16]));
    if artifact_path.is_file() {
        return Ok(artifact_path);
    }

    let pid = std::process::id();
    let tmp_c = dir.join(format!(".rt_{pid}_{}.c", &hex[..8]));
    let tmp_out = dir.join(format!(".rt_{pid}_{}.{ext}", &hex[..8]));
    std::fs::write(&tmp_c, LUMEN_RUNTIME).map_err(|e| format!("cannot write tmp rt: {e}"))?;

    let mut cmd = Command::new(&clang.program);
    prepend_path(&mut cmd, clang.bin_dir.as_deref());
    add_clang_target(&mut cmd, target);
    for f in opt.split_whitespace() {
        cmd.arg(f);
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
    if target.is_linux() {
        cmd.arg("-fPIE");
    }
    cmd.args(["-c", "-o"]);
    cmd.arg(&tmp_out);
    cmd.arg(&tmp_c);
    let status = cmd.status();
    let _ = std::fs::remove_file(&tmp_c);
    match status {
        Ok(s) if s.success() && tmp_out.is_file() => {
            if std::fs::rename(&tmp_out, &artifact_path).is_err() {
                if artifact_path.is_file() {
                    let _ = std::fs::remove_file(&tmp_out);
                    return Ok(artifact_path);
                }
                let _ = std::fs::copy(&tmp_out, &artifact_path);
                let _ = std::fs::remove_file(&tmp_out);
            }
            if artifact_path.is_file() {
                Ok(artifact_path)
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

fn add_clang_target(cmd: &mut Command, target: HostedTarget) {
    if Some(target) != HostedTarget::host() {
        cmd.arg(format!("--target={}", target.llvm_triple()));
    }
}

fn ensure_target_linker_inputs(target: HostedTarget, clang: &Path) {
    if target == HostedTarget::WindowsGnuX64
        && HostedTarget::host() == Some(HostedTarget::LinuxGnuX64)
    {
        let result = Command::new(clang)
            .args(["--target=x86_64-w64-windows-gnu", "-print-file-name=crt2.o"])
            .output();
        let crt = result
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .unwrap_or_default();
        if crt.is_empty() || crt == "crt2.o" || !Path::new(&crt).is_file() {
            fatal("error: Windows GNU cross-link inputs are missing. Install MinGW-w64 (CRT, headers, and winpthreads) and retry.");
        }
    }
}

fn build_llvm(prog: &ast::Program, file: &str, src: &str, args: &[String], target: HostedTarget) {
    let gpu_arch = opt_value(args, "--gpu-arch").unwrap_or_else(|| "sm_75".into());
    let native =
        has_flag(args, "--native") || std::env::var("LUMEN_MARCH").as_deref() == Ok("native");
    let cpu = opt_value(args, "--cpu");
    let fast_math = has_flag(args, "--fast-math");
    let windows_gui = target == HostedTarget::WindowsGnuX64 && has_flag(args, "--windows-gui");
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

    let ll = match lumenc::llvmgen::LlvmGen::new_for_target(target)
        .generate_with_gpu_arch(prog, &gpu_arch)
    {
        Ok(s) => s,
        Err(e) => fatal_pretty("compile", &e, src),
    };

    // parse -o out / default name from args (reuse the same shape as build)
    let suffix = target.exe_suffix();
    let mut out = opt_output(args, format!("{}{suffix}", file_stem(file)));
    if out == format!("a{suffix}") {
        out = format!("{}{suffix}", file_stem(file));
    }

    let stem = out.strip_suffix(suffix).unwrap_or(&out);
    let ll_path = format!("{stem}.ll");
    if let Err(e) = std::fs::write(&ll_path, &ll) {
        fatal(&format!("error writing ir: {e}"));
    }

    // clang drives the whole chain: .ll -> .o, links cached lumen_rt.o / lumen_rt.bc via lld.
    let clang = lumenc::llvm::find_clang()
        .unwrap_or_else(|| fatal(&format!("error: {}", lumenc::llvm::install_hint())));
    ensure_target_linker_inputs(target, &clang.program);
    let opt = std::env::var("LUMEN_LLVM_OPT").unwrap_or_else(|_| "-O3".into());
    let march_flag = if native {
        Some("-march=native".to_string())
    } else {
        cpu.as_ref().map(|c| format!("-march={c}"))
    };

    let mut fallback_rt: Option<String> = None;
    let rt_input = match cached_runtime_artifact(
        &clang,
        &opt,
        march_flag.as_deref(),
        fast_math,
        want_lto,
        pgo_gen,
        target,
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
    };

    let mut cmd = Command::new(&clang.program);
    prepend_path(&mut cmd, clang.bin_dir.as_deref());
    add_clang_target(&mut cmd, target);
    for f in opt.split_whitespace() {
        cmd.arg(f);
    }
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
    cmd.arg("-fuse-ld=lld");
    if cfg!(target_os = "linux") {
        // Versioned distro packages need not provide an unversioned ld.lld,
        // and an explicit LUMEN_LLD override must select the actual linker.
        let lld = lumenc::llvm::find_lld()
            .unwrap_or_else(|| fatal(&format!("error: {}", lumenc::llvm::install_hint())));
        cmd.arg(format!("--ld-path={}", lld.program.display()));
    }
    if !target.is_linux() {
        if Some(target) != HostedTarget::host() {
            cmd.arg("-Wl,--no-insert-timestamp");
        } else {
            cmd.arg("-Wl,/Brepro");
        }
        if windows_gui {
            cmd.arg("-Wl,/subsystem:windows");
        }
    }
    if target.is_linux() {
        cmd.args(["-fPIE", "-pie"]);
    }
    cmd.args([
        "-Wno-override-module",
        "-o",
        &out,
        &ll_path,
        &rt_input,
        "-lm",
    ]);
    if !target.is_linux() {
        cmd.arg("-lws2_32");
    }
    if target.is_linux() {
        cmd.arg("-ldl");
    }
    for lib in collect_extlib_args(prog, target) {
        cmd.arg(lib);
    }
    apply_native_manifest_args(&mut cmd, file);
    match cmd.status() {
        Ok(s) if s.success() => {
            if let Some(rt_path) = &fallback_rt {
                let _ = std::fs::remove_file(rt_path);
            }
            if has_flag(args, "--repro") {
                write_build_report(&out, target.cli_triple(), "llvm", src, args, &[&out]);
            }
            println!("built {out}  (llvm ir: {ll_path})");
        }
        Ok(s) => fatal(&format!("clang/lld failed with status {:?}", s.code())),
        Err(e) => fatal(&format!(
            "could not run clang (is the LLVM toolchain installed?): {e}"
        )),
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

fn collect_extlib_args(prog: &ast::Program, target: HostedTarget) -> Vec<String> {
    let mut libs = Vec::new();
    for item in prog {
        if let ast::Item::ExternBlock(b) = item {
            let arg = if target.is_linux() {
                let lib = b.lib.trim();
                if lib.contains('/') {
                    lib.to_string()
                } else if lib.contains(".so.") {
                    format!("-l:{lib}")
                } else {
                    let base = lib
                        .strip_prefix("lib")
                        .unwrap_or(lib)
                        .trim_end_matches(".so")
                        .trim_end_matches(".a");
                    format!("-l{base}")
                }
            } else {
                let base = b.lib.trim_end_matches(".dll").trim_end_matches(".so");
                format!("-l{base}")
            };
            if arg != "-l" && !libs.contains(&arg) {
                libs.push(arg);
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
    eprintln!("{msg}");
    std::process::exit(1);
}

fn print_pretty(kind: &str, msg: &str, src: &str) {
    let (headline, line_no) = match find_lineno(msg) {
        Some(n) => {
            let trimmed = msg
                .rfind(" (line ")
                .map(|i| &msg[..i])
                .unwrap_or(msg)
                .trim_end();
            (trimmed.to_string(), Some(n))
        }
        None => (msg.to_string(), None),
    };
    let tag = if kind.is_empty() {
        "error".to_string()
    } else {
        format!("{kind} error")
    };
    eprintln!("{tag}: {headline}");
    if let Some(n) = line_no {
        if let Some(text) = src.lines().nth(n - 1) {
            eprintln!("  {n:>4} | {text}");
            let indent = text.len().saturating_sub(text.trim_start().len());
            eprintln!("       | {}^", " ".repeat(indent));
        } else {
            eprintln!("  (at line {n})");
        }
    }
}

fn fatal_pretty(kind: &str, msg: &str, src: &str) -> ! {
    print_pretty(kind, msg, src);
    std::process::exit(1);
}

/// Runtime failure with the interpreter's call frames. Native backends print a
/// native stack trace from the runtime instead.
fn fatal_runtime(msg: &str, src: &str, trace: &[String]) -> ! {
    print_pretty("runtime", msg, src);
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
        CompileError::Parse(m) => ("parse", m.clone()),
        CompileError::Import(m) => ("import", m.clone()),
    };
    fatal_pretty(kind, &msg, src);
}

fn find_lineno(msg: &str) -> Option<usize> {
    let idx = msg.find("line ")? + 5;
    let digits: String = msg[idx..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn run_source(src: &str, base_dir: &std::path::Path) {
    let optimize = std::env::var("LUMEN_NO_OPT").as_deref() != Ok("1");
    let prog = match lumenc::compile(src, base_dir, optimize) {
        Ok(p) => p,
        Err(e) => fatal_compile(e, src),
    };
    let mut interp = interp::Interp::new();
    if let Err(e) = interp.run(&prog) {
        let line = interp.current_line();
        let trace = interp.trace();
        if line != 0 {
            fatal_runtime(&format!("{e} (line {line})"), src, &trace);
        }
        fatal_runtime(&e, src, &trace);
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
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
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
        let executable = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_string()
        };
        let readme = format!(
            "# {name}\n\nRun via interpreter:\n\n```sh\nlumen run\n```\n\nRun tests:\n\n```sh\nlumen test\n```\n\nBuild native binary:\n\n```sh\nlumen build -o {executable}\n```\n"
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

fn discover_test_files(target: &Path) -> Vec<std::path::PathBuf> {
    if target.is_file() {
        return vec![target.to_path_buf()];
    }
    let mut found = Vec::new();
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

    fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                if p.file_name().and_then(|s| s.to_str()) == Some("lumen_modules") {
                    continue;
                }
                walk(&p, out);
            } else if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if name.ends_with(".lm")
                    && (name.starts_with("test_") || name.ends_with("_test.lm"))
                {
                    out.push(p);
                }
            }
        }
    }
    for d in search_dirs {
        walk(&d, &mut found);
    }
    found.sort();
    found.dedup();
    found
}

fn build_test_harness_source(src: &str, test_fns: &[String]) -> String {
    if test_fns.is_empty() {
        return src.to_string();
    }
    let mut out = src.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("\nfn main():\n    let __passed = 0\n    let __failed = 0\n");
    for name in test_fns {
        out.push_str(&format!(
            "    try:\n        {name}()\n        print(\"  ok   {name}\")\n        __passed += 1\n    catch __e:\n        print(f\"  FAIL {name}: {{__e}}\")\n        __failed += 1\n"
        ));
    }
    out.push_str("    if __failed > 0:\n        raise f\"{__failed} test(s) failed\"\n");
    out
}

fn run_tests_cmd(args: &[String]) {
    let mut target: Option<String> = None;
    let mut filter: Option<String> = None;
    let mut all_backends = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--all-backends" => all_backends = true,
            "--filter" => {
                filter = args.get(i + 1).cloned();
                i += 1;
            }
            a if a.starts_with("--filter=") => {
                filter = a.strip_prefix("--filter=").map(String::from);
            }
            a if !a.starts_with('-') => target = Some(a.to_string()),
            other => fatal(&format!("unknown `lumen test` flag '{other}'")),
        }
        i += 1;
    }

    let root = Path::new(target.as_deref().unwrap_or("."));
    let files = discover_test_files(root);
    if files.is_empty() {
        fatal(&format!(
            "no test files (*_test.lm / test_*.lm) found under {}",
            root.display()
        ));
    }

    let optimize = std::env::var("LUMEN_NO_OPT").as_deref() != Ok("1");
    let start_all = std::time::Instant::now();
    let mut passed_files = 0usize;
    let mut failed_files = 0usize;
    let self_exe = std::env::current_exe().ok();

    for file_path in &files {
        let src = match std::fs::read_to_string(file_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("FAIL {}: {e}", file_path.display());
                failed_files += 1;
                continue;
            }
        };
        let parsed = match lumenc::parse_program(&src) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("FAIL {}: {e}", file_path.display());
                failed_files += 1;
                continue;
            }
        };

        let mut test_fns: Vec<String> = parsed
            .iter()
            .filter_map(|it| match it {
                ast::Item::Fn(f) if f.has_attr("test") => Some(f.name.clone()),
                _ => None,
            })
            .filter(|name| match &filter {
                Some(pat) => name.contains(pat.as_str()),
                None => true,
            })
            .collect();
        let has_main = parsed
            .iter()
            .any(|it| matches!(it, ast::Item::Fn(f) if f.name == "main"));
        if has_main {
            test_fns.clear();
        }
        if test_fns.is_empty() && !has_main {
            continue;
        }

        println!("running {}", file_path.display());
        let wrapped = build_test_harness_source(&src, &test_fns);
        let base_dir = entry_dir(&file_path.to_string_lossy());

        let wrapped_c = wrapped.clone();
        let base_c = base_dir.clone();
        let interp_res = std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(move || {
                let prog =
                    lumenc::compile(&wrapped_c, &base_c, optimize).map_err(|e| e.to_string())?;
                let mut it = interp::Interp::new();
                it.run(&prog)
            })
            .expect("spawn test thread")
            .join()
            .expect("test thread panicked");

        let mut ok = match interp_res {
            Ok(()) => true,
            Err(e) => {
                eprintln!("FAIL {} (interpreter): {e}", file_path.display());
                false
            }
        };

        if ok && all_backends {
            if let Some(exe) = &self_exe {
                let tmp_dir = std::env::temp_dir().join(format!(
                    "lumen-test-{}-{}",
                    std::process::id(),
                    passed_files + failed_files
                ));
                let _ = std::fs::create_dir_all(&tmp_dir);
                let tmp_src = base_dir.join(".lumen_test_tmp.lm");
                let tmp_out = tmp_dir.join(if cfg!(windows) {
                    "runner.exe"
                } else {
                    "runner"
                });
                if std::fs::write(&tmp_src, &wrapped).is_ok() {
                    let b = Command::new(exe)
                        .args([
                            "build",
                            &tmp_src.to_string_lossy(),
                            "-o",
                            &tmp_out.to_string_lossy(),
                        ])
                        .output();
                    match b {
                        Ok(out) if out.status.success() => {
                            let run_native = Command::new(&tmp_out).output();
                            match run_native {
                                Ok(ro) if ro.status.success() => {
                                    println!(
                                        "  ok   native ({})",
                                        if cfg!(target_os = "linux") {
                                            "LLVM"
                                        } else {
                                            "selected backend"
                                        }
                                    );
                                }
                                Ok(ro) => {
                                    eprintln!(
                                        "FAIL {} (native exit {}): {}",
                                        file_path.display(),
                                        ro.status,
                                        String::from_utf8_lossy(&ro.stderr)
                                    );
                                    ok = false;
                                }
                                Err(e) => {
                                    eprintln!("FAIL {} (native run): {e}", file_path.display());
                                    ok = false;
                                }
                            }
                        }
                        Ok(out) => {
                            eprintln!(
                                "FAIL {} (native build): {}",
                                file_path.display(),
                                String::from_utf8_lossy(&out.stderr)
                            );
                            ok = false;
                        }
                        Err(e) => {
                            eprintln!("FAIL {} (spawn build): {e}", file_path.display());
                            ok = false;
                        }
                    }
                    let _ = std::fs::remove_file(&tmp_src);
                }
                let _ = std::fs::remove_dir_all(&tmp_dir);
            }
        }

        if ok {
            passed_files += 1;
        } else {
            failed_files += 1;
        }
    }

    let elapsed = start_all.elapsed();
    println!(
        "\ntest result: {}. {} file(s) passed; {} failed ({:.2?})",
        if failed_files == 0 { "ok" } else { "FAILED" },
        passed_files,
        failed_files,
        elapsed
    );
    if failed_files > 0 {
        std::process::exit(1);
    }
}

fn print_usage() {
    eprintln!(
        "Lumen {} - the Lumen programming language\n",
        env!("CARGO_PKG_VERSION")
    );
    eprintln!("USAGE:");
    eprintln!("  lumen run    [file.lm] [--vm]        run via Tier-0 interpreter or --vm register bytecode VM (uses lumen.toml entry if omitted)");
    eprintln!(
        "  lumen build  [file.lm] [-o out] [--kind exe|cdylib] [--icon <p>] [--native] [--windows-gui] [--lto] [--pgo-gen] [--pgo-use <p>] [--backend llvm|asm]"
    );
    eprintln!(
        "                                        exe: native executable (default); cdylib: shared library with typed C exports (Windows only)"
    );
    eprintln!("  lumen test   [path] [--filter <pat>] [--all-backends]");
    eprintln!("                                        run @test suites across interpreter or all native backends");
    eprintln!("  lumen -c     \"<source>\"               run inline source");
    eprintln!("  lumen new    [--lib] [--template T] <name>  scaffold a project (desktop template available)");
    eprintln!("  lumen init   [--lib]                 scaffold a project or package in the cwd");
    eprintln!("  lumen check  [file.lm]               parse + compile-check, no output");
    eprintln!("  lumen emit   [file.lm]               print generated x86-64 assembly");
    eprintln!("  lumen fmt    [paths...] [--check]    format .lm sources (4-space indent)");
    eprintln!("  lumen doc    [path] [-o d] [--format md|html]  generate API docs");
    eprintln!("  lumen bindgen <hdr.h> [-o out.lm] [--lib <n>] [--prefix <p>]  C header to FFI");
    eprintln!("  lumen add    <pkg>[@ver]|--path <d>  add a dependency to lumen.toml + install");
    eprintln!(
        "  lumen remove <pkg...>                remove dependency from lumen.toml & lumen_modules/"
    );
    eprintln!(
        "  lumen install [pkg|url ...]          install dependencies from lumen.toml or lumen.pkg"
    );
    eprintln!("  lumen search [query]                 search the package registry index.json");
    eprintln!("  lumen pkg    check [dir]             validate lumen.toml & package files + SHA-256 digests");
    eprintln!("  lumen venv   <dir>                   create an isolated package environment");
    eprintln!("  lumen update                         download + install a newer compiler (LUMEN_UPDATE_URL=owner/repo)");
    eprintln!("  lumen repl                           interactive read-eval-print loop");
    eprintln!(
        "  lumen doctor                         check the native-build toolchain (clang, lld, gcc, windres)"
    );
    eprintln!("  lumen tokens <file.lm>               dump tokens (debug)");
    eprintln!("  lumen ast    <file.lm>               dump the AST (debug)");
    eprintln!(
        "  lumen decls  <file.lm>               dump declaration name spans as TSV (tooling)"
    );
    eprintln!("  lumen version                        print the version");
}

// `lumen doctor`: report whether the native-build toolchain is reachable.
// `--json` emits the same facts for release lockfiles and CI.
fn run_doctor(args: &[String]) {
    if args.iter().skip(2).any(|a| a == "--json") {
        return run_doctor_json();
    }
    println!("Lumen {} - toolchain check\n", env!("CARGO_PKG_VERSION"));
    let mut ok = hosted_target() != "unsupported";
    match lumenc::toolchain::find_cc() {
        Some(t) => println!(
            "  gcc      found    {}  (via {})",
            t.program.display(),
            t.source
        ),
        None => {
            if !cfg!(target_os = "linux") {
                ok = false;
            }
            println!(
                "  gcc      MISSING  ({})",
                if cfg!(target_os = "linux") {
                    "optional on Linux; LLVM is required"
                } else {
                    "required for assembly builds"
                }
            );
        }
    }
    match lumenc::toolchain::find_tool("windres", Some("LUMEN_WINDRES")) {
        Some(t) => println!(
            "  windres  found    {}  (via {})  [optional, for --icon]",
            t.program.display(),
            t.source
        ),
        None => println!("  windres  missing  (optional; only needed for --icon)"),
    }
    // Clang/lld decide the default backend (RK-04): keep this in sync with the
    // auto-selection in build_native().
    let clang = lumenc::llvm::find_clang();
    let lld = lumenc::llvm::find_lld();
    match &clang {
        Some(t) => println!(
            "  clang    found    {}  (via {})",
            t.program.display(),
            t.source
        ),
        None => println!(
            "  clang    missing  ({})",
            if cfg!(target_os = "linux") {
                "required for Linux native builds"
            } else {
                "optional; with lld, enables the LLVM backend"
            }
        ),
    }
    match &lld {
        Some(t) => println!(
            "  lld      found    {}  (via {})",
            t.program.display(),
            t.source
        ),
        None => println!(
            "  lld      missing  ({})",
            if cfg!(target_os = "linux") {
                "required for Linux native builds"
            } else {
                "optional; with clang, enables the LLVM backend"
            }
        ),
    }
    if cfg!(target_os = "linux") {
        match lumenc::toolchain::find_tool("curl", None) {
            Some(t) => println!(
                "  curl     found    {}  (via {})  [HTTP and package downloads]",
                t.program.display(),
                t.source
            ),
            None => {
                println!("  curl     missing  [HTTP and package downloads require curl on Linux]")
            }
        }
    }
    let auto_llvm = clang.is_some() && lld.is_some();
    match std::env::var("LUMEN_BACKEND")
        .ok()
        .as_deref()
        .map(str::trim)
    {
        Some(b @ ("llvm" | "asm" | "gcc")) => {
            println!("  backend  {}  (forced by LUMEN_BACKEND)", b);
        }
        Some(_) => {
            println!("  note: unrecognized LUMEN_BACKEND value; backend selection is automatic")
        }
        None => {
            if cfg!(target_os = "linux") && auto_llvm {
                println!("  backend  llvm  (required on Linux)");
            } else if cfg!(target_os = "linux") {
                println!("  backend  llvm  (required on Linux; unavailable)");
            } else if auto_llvm {
                println!("  backend  llvm  (auto; clang+lld found)  [asm via --backend asm]");
            } else {
                println!("  backend  asm   (auto; clang/lld missing)");
                if clang.is_none() {
                    println!(
                        "  note [E_LLVM_TOOLCHAIN_FALLBACK]: LLVM toolchain unavailable; \
                         builds use the gcc (asm) backend until clang+lld are installed"
                    );
                }
            }
        }
    }
    if cfg!(target_os = "linux") {
        ok = match std::env::var("LUMEN_BACKEND")
            .ok()
            .as_deref()
            .map(str::trim)
        {
            Some("llvm") | None => hosted_target() == "x86_64-unknown-linux-gnu" && auto_llvm,
            Some("asm") | Some("gcc") => false,
            Some(_) => false,
        };
    }
    println!();
    if ok {
        if cfg!(target_os = "linux") {
            println!("Linux LLVM builds are ready: `lumen build file.lm -o file`");
        } else {
            println!("Native builds are ready: `lumen build file.lm -o file.exe`");
        }
    } else {
        if cfg!(target_os = "linux") {
            println!("{}", lumenc::llvm::install_hint());
        } else {
            println!("{}", lumenc::toolchain::install_hint());
        }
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
    let curl = lumenc::toolchain::find_tool("curl", None);
    let auto_llvm = clang.is_some() && lld.is_some();
    let backend = match std::env::var("LUMEN_BACKEND")
        .ok()
        .as_deref()
        .map(str::trim)
    {
        Some(b @ ("llvm" | "asm" | "gcc")) => b.to_string(),
        _ if cfg!(target_os = "linux") => "llvm".to_string(),
        _ if auto_llvm => "llvm".to_string(),
        _ => "asm".to_string(),
    };
    let ready = if cfg!(target_os = "linux") {
        hosted_target() == "x86_64-unknown-linux-gnu" && auto_llvm && backend == "llvm"
    } else if hosted_target() == "unsupported" {
        false
    } else {
        gcc.is_some()
    };
    println!("{{");
    println!("  \"schema\": 1,");
    println!("  \"compiler\": \"{}\",", env!("CARGO_PKG_VERSION"));
    println!("  \"target\": \"{}\",", hosted_target());
    println!("  \"backend\": \"{backend}\",");
    println!("  \"ready\": {ready},");
    println!("  \"tools\": {{");
    println!("    \"gcc\": {},", tool_json(gcc));
    println!("    \"windres\": {},", tool_json(windres));
    println!("    \"clang\": {},", tool_json(clang));
    println!("    \"lld\": {},", tool_json(lld));
    println!("    \"curl\": {}", tool_json(curl));
    println!("  }}");
    println!("}}");
    if !ready {
        std::process::exit(1);
    }
}

fn run_repl() {
    use std::collections::HashMap;
    use std::io::{self, Write};

    println!(
        "Lumen {} REPL - type :help for commands, :quit to exit",
        env!("CARGO_PKG_VERSION")
    );
    let mut interp = interp::Interp::new();
    let mut env: HashMap<String, interp::Value> = HashMap::new();
    let mut lifter = lumenc::lift::ReplLifter::default();
    let stdin = io::stdin();

    loop {
        print!("lumen> ");
        let _ = io::stdout().flush();
        let mut line = String::new();
        if stdin.read_line(&mut line).unwrap_or(0) == 0 {
            println!();
            break;
        }
        let trimmed = line.trim_end();
        match trimmed.trim() {
            "" => continue,
            ":quit" | ":q" | "exit" => break,
            ":help" | ":h" => {
                println!(":quit  exit   |   :help  this message");
                println!("Enter any Lumen statement or expression. Multi-line blocks:");
                println!(
                    "end a header with ':' then keep typing indented lines, blank line to run."
                );
                continue;
            }
            _ => {}
        }

        let mut buf = line.clone();
        // A line ending in `:` opens a block, so keep reading indented
        // continuation lines until a blank line, then evaluate the whole thing.
        if trimmed.ends_with(':') {
            loop {
                print!("  ... ");
                let _ = io::stdout().flush();
                let mut cont = String::new();
                if stdin.read_line(&mut cont).unwrap_or(0) == 0 || cont.trim().is_empty() {
                    break;
                }
                buf.push_str(&cont);
            }
        }

        let mut prog = match lumenc::parse_program(&buf) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("{e}");
                continue;
            }
        };
        lumenc::desugar::desugar_program(&mut prog);
        lifter.lift_submission(&mut prog, env.keys().cloned().collect());
        let stmts = interp.register_decls(&prog);
        for s in &stmts {
            match interp.repl_exec(s, &mut env) {
                Ok(Some(v)) if !matches!(v, interp::Value::Nil) => println!("{v}"),
                Ok(_) => {}
                Err(e) => eprintln!("runtime error: {e}"),
            }
        }
    }
    println!("bye.");
}
