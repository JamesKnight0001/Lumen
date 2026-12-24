//! Building kernels, drivers and firmware.

use super::*;

/// Bare-metal freestanding image (`i686`/`x86_64`/`aarch64`/`riscv64`/`thumbv7em` ELF),
/// native Windows kernel driver (`.sys`), or UEFI application (`.efi`).
pub(super) fn build_freestanding(prog: &ast::Program, file: &str, src: &str, args: &[String]) {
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
    let code_model = code_model(args);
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
            if let Some(model) = &code_model {
                ccmd.arg(format!("-mcmodel={model}"));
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
        // Older clang releases reject the data layout of the UEFI target, or do
        // not know the target for this processor. The Windows target makes the same COFF
        // object there; the linker sets the EFI subsystem.
        if let Ok(o) = &result {
            let said = String::from_utf8_lossy(&o.stderr);
            if !o.status.success() && (said.contains("data layout") || said.contains("unknown target triple")) {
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
        if flags.debug {
            // The symbols go next to the driver. It holds only their file
            // name, so WinDbg looks there and no path of this computer ships.
            let pdb = Path::new(&out).with_extension("pdb");
            lcmd.args(["/DEBUG", "/OPT:REF", "/PDBALTPATH:%_PDB%"]);
            lcmd.arg(format!("/PDB:{}", pdb.display()));
        }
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

    let entry = own_entry(args);
    let ir = match lumenc::freestanding::generate_ir_with_entry(prog, &target, dbg_f, entry.as_deref()) {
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
    if let Some(model) = &code_model {
        ccmd.arg(format!("-mcmodel={model}"));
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

/// Where the code may be in memory: `kernel` for the top 2 GiB, `large` for
/// any address. Without the option it is the first 2 GiB.
fn code_model(args: &[String]) -> Option<String> {
    let model = opt_value(args, "--mcmodel").or_else(|| {
        args.iter()
            .find_map(|a| a.strip_prefix("--mcmodel=").map(str::to_string))
    })?;
    match model.as_str() {
        "small" | "kernel" | "large" => Some(model),
        _ => fatal(&format!(
            "error: --mcmodel {model}: use `small`, `kernel` or `large`"
        )),
    }
}
