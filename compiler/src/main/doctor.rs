//! `lumen doctor`.

use super::*;

pub(super) fn tool_version(program: &Path) -> String {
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

// `lumen doctor`: report whether the native-build toolchain is reachable.
// `--json` emits the same facts for release lockfiles and CI.
pub(super) fn run_doctor(args: &[String]) {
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

pub(super) fn tool_json(tool: Option<lumenc::toolchain::Tool>) -> String {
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

pub(super) fn run_doctor_json() {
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
