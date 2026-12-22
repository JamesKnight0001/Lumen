//! Compilers, linkers, archives and libraries.

use super::*;

// Prepend `dir` to the child command's PATH so a located tool finds its
// siblings (gcc -> as/ld) even when the parent shell's PATH lacks them.
pub(super) fn prepend_path(cmd: &mut Command, dir: Option<&Path>) {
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

/// Compile a library-mode object (no CRT startup, no `main`): exports plus the
/// one-time initializer, with runtime symbols left undefined.
pub(super) fn compile_lib_object(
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
pub(super) fn compile_runtime_object(stem: &str, use_llvm: bool, target: &str) -> Result<String, String> {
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

pub(super) fn archive(objects: &[String], out: &str) -> Result<(), String> {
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
pub(super) fn find_elf_lld() -> Option<std::path::PathBuf> {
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

pub(super) fn find_objcopy() -> Option<std::path::PathBuf> {
    lumenc::llvm::find("llvm-objcopy", Some("LUMEN_OBJCOPY"))
        .or_else(|| lumenc::toolchain::find_tool("objcopy", Some("LUMEN_OBJCOPY")))
        .map(|t| t.program)
}

/// Locate a COFF/PE `lld-link` (preferred) or `rust-lld` in `link` flavor.
pub(super) fn find_coff_lld() -> Option<(std::path::PathBuf, bool)> {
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

/// Windows libraries that every MinGW toolchain has an import library for.
pub(super) const COMMON_WINDOWS_LIBS: &[&str] = &[
    "advapi32", "comctl32", "comdlg32", "gdi32", "kernel32", "msvcrt", "ntdll", "ole32", "oleaut32",
    "shell32", "user32", "winmm", "ws2_32",
];

/// The DLL to link against when `from "x.dll"` has no import library: next to
/// the source file first, then in the Windows system folder. Both linkers
/// accept a DLL in place of an import library.
pub(super) fn dll_without_import_library(cmd: &Command, prog: &ast::Program, lib: &str) -> Option<std::path::PathBuf> {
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

pub(super) fn collect_extlibs(prog: &ast::Program) -> Vec<String> {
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
