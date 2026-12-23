//! Building programs and libraries for this computer.

use super::*;

pub(super) fn build(prog: &ast::Program, file: &str, src: &str, args: &[String]) {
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

/// Build a shared library (`.dll` / `.so` / `.dylib`) with an explicit C ABI.
pub(super) fn build_cdylib(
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
        let mut gen = lumenc::llvmgen::LlvmGen::new().with_opt_level(&flags.opt_for_llvm());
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
            write_pdb(&mut cmd, &flags, &out);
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

/// Embeddable static library: library-mode object + runtime object in a `.a`.
pub(super) fn build_staticlib(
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
pub(super) fn build_obj(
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

pub(super) fn build_llvm(prog: &ast::Program, file: &str, src: &str, args: &[String]) {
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

    let mut gen = lumenc::llvmgen::LlvmGen::new().with_target(&target).with_opt_level(&flags.opt_for_llvm());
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

    // Objects are cached by content in .lumen_cache. A large program is split
    // into units, so an edit compiles only the unit it is in (PERF-28).
    let cacheable = !flags.no_cache
        && flags.sanitizers.is_empty()
        && !want_lto
        && pgo_gen.is_none()
        && pgo_use.is_none();
    let objects = if cacheable {
        let mut unit_flags = vec![format!("--target={}", lumenc::llvmgen::llvm_triple(&target))];
        unit_flags.extend(opt.split_whitespace().map(String::from));
        unit_flags.extend(pic.then(|| "-fPIC".into()));
        unit_flags.extend(flags.debug.then(|| "-g".into()));
        unit_flags.extend(march_flag.clone());
        unit_flags.extend(fast_math.then(|| "-ffast-math".into()));
        cached_objects(&clang, &ll, &ll_path, &unit_flags)
    } else {
        None
    };
    let module_inputs = objects.unwrap_or_else(|| vec![ll_path.clone()]);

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
        write_pdb(&mut cmd, &flags, &out);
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
    cmd.args(["-Wno-override-module", "-o", &out]).args(&module_inputs).arg(&rt_input);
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

/// How WinDbg and Visual Studio show Lumen values.
const NATVIS: &str = include_str!("../../runtime/lumen.natvis");

/// Writes the symbols of a debug build to a .pdb next to the program, for
/// WinDbg and Visual Studio. The program itself has them as DWARF, for gdb and
/// lldb.
fn write_pdb(cmd: &mut Command, flags: &BuildFlags, out: &str) {
    if !flags.debug {
        return;
    }
    let pdb = Path::new(out).with_extension("pdb");
    cmd.arg("-Xlinker").arg(format!("--pdb={}", pdb.display()));
    cmd.args(["-Xlinker", "-Xlink=/pdbaltpath:%_PDB%"]);
    let cache = Path::new(".lumen_cache");
    let natvis = cache.join("lumen.natvis");
    if std::fs::create_dir_all(cache).and_then(|()| std::fs::write(&natvis, NATVIS)).is_ok() {
        cmd.arg("-Xlinker").arg(format!("-Xlink=/natvis:{}", natvis.display()));
    }
}

/// The objects of the program `ll`, compiled now or taken from the cache. None
/// when a unit does not compile: the link step then compiles `ll_path` itself
/// and shows clang's messages.
fn cached_objects(
    clang: &lumenc::toolchain::Tool,
    ll: &str,
    ll_path: &str,
    flags: &[String],
) -> Option<Vec<String>> {
    let forced: Option<usize> = std::env::var("LUMEN_LLVM_UNITS").ok().and_then(|n| n.parse().ok());
    let count = forced.map_or_else(|| lumenc::llvm_units::unit_count(ll), |n| n.clamp(1, 64));
    let units = (count > 1).then(|| lumenc::llvm_units::split(ll, count)).flatten();
    if units.is_none() && count > 1 && forced.is_some() && !flags.iter().any(|f| f == "-g") {
        fatal("error: LUMEN_LLVM_UNITS: this program cannot be split into units");
    }
    let cache = std::path::Path::new(".lumen_cache");
    std::fs::create_dir_all(cache).ok()?;
    let compile = |i: usize, text: &str, source: Option<&str>| -> Option<String> {
        let key = [text, &flags.join(" "), env!("CARGO_PKG_VERSION")].join("\0");
        let hex = lumenc::sha256::to_hex(&lumenc::sha256::digest(key.as_bytes()));
        let object = cache.join(format!("{}.o", &hex[..16]));
        if !object.is_file() {
            let unit_path = cache.join(format!("{}.{}.{i}.ll", &hex[..16], std::process::id()));
            let input = match source {
                Some(path) => std::path::Path::new(path),
                None => {
                    std::fs::write(&unit_path, text).ok()?;
                    &unit_path
                }
            };
            let mut cmd = Command::new(&clang.program);
            prepend_path(&mut cmd, clang.bin_dir.as_deref());
            cmd.args(flags).args(["-Wno-override-module", "-c"]).arg(input).arg("-o").arg(&object);
            let done = cmd.status();
            let _ = std::fs::remove_file(&unit_path);
            if !done.is_ok_and(|s| s.success()) {
                return None;
            }
        }
        Some(object.to_string_lossy().into_owned())
    };
    let Some(units) = units else {
        return Some(vec![compile(0, ll, Some(ll_path))?]);
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let objects: Vec<std::sync::OnceLock<Option<String>>> = units.iter().map(|_| Default::default()).collect();
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(units.len());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(text) = units.get(i) else { break };
                let _ = objects[i].set(compile(i, text, None));
            });
        }
    });
    let objects: Option<Vec<String>> = objects.into_iter().map(|o| o.into_inner().flatten()).collect();
    if objects.is_none() {
        if forced.is_some() {
            fatal("error: LUMEN_LLVM_UNITS: a unit did not compile");
        }
        eprintln!("warning: could not compile the program in units; compiling it as one, which takes longer");
    }
    objects
}
