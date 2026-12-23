//! Built-in functions and atomics.

use super::*;

pub(super) fn check_arity(what: &str, got: usize, want: usize) -> Result<(), String> {
    if got == want {
        Ok(())
    } else {
        Err(format!("freestanding: {what} expects {want} argument(s), got {got}"))
    }
}

pub(super) fn gen_intrinsic(
    module: &str,
    name: &str,
    args: &[Expr],
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<String, String> {
    match (module, name) {
        ("cpu", "hlt") => {
            check_arity("cpu.hlt", args.len(), 0)?;
            if ctx.target == TARGET_AARCH64 || ctx.target == TARGET_THUMBV7EM || ctx.target == TARGET_RISCV64 {
                out.push_str("  call void asm sideeffect \"wfi\", \"\"()\n");
            } else {
                out.push_str("  call void asm sideeffect \"hlt\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            }
            Ok("0".into())
        }
        ("cpu", "cli") => {
            check_arity("cpu.cli", args.len(), 0)?;
            if ctx.target == TARGET_AARCH64 || ctx.target == TARGET_AARCH64_UEFI || ctx.target == TARGET_AARCH64_WIN_DRIVER {
                out.push_str("  call void asm sideeffect \"msr daifset, #2\", \"~{memory}\"()\n");
            } else if ctx.target == TARGET_RISCV64 {
                out.push_str("  call void asm sideeffect \"csrci mstatus, 8\", \"~{memory}\"()\n");
            } else {
                out.push_str("  call void asm sideeffect \"cli\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            }
            Ok("0".into())
        }
        ("cpu", "sti") => {
            check_arity("cpu.sti", args.len(), 0)?;
            if ctx.target == TARGET_AARCH64 || ctx.target == TARGET_AARCH64_UEFI || ctx.target == TARGET_AARCH64_WIN_DRIVER {
                out.push_str("  call void asm sideeffect \"msr daifclr, #2\", \"~{memory}\"()\n");
            } else if ctx.target == TARGET_RISCV64 {
                out.push_str("  call void asm sideeffect \"csrsi mstatus, 8\", \"~{memory}\"()\n");
            } else {
                out.push_str("  call void asm sideeffect \"sti\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            }
            Ok("0".into())
        }
        ("cpu", "pause") => {
            check_arity("cpu.pause", args.len(), 0)?;
            if ctx.target == TARGET_AARCH64 || ctx.target == TARGET_THUMBV7EM {
                out.push_str("  call void asm sideeffect \"yield\", \"\"()\n");
            } else if ctx.target == TARGET_RISCV64 {
                out.push_str("  call void asm sideeffect \"nop\", \"\"()\n");
            } else {
                out.push_str("  call void asm sideeffect \"pause\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            }
            Ok("0".into())
        }
        ("cpu", "dsb" | "isb" | "dmb" | "eret" | "wfe" | "sev") => {
            check_arity(&format!("cpu.{name}"), args.len(), 0)?;
            let instr = match name {
                "dsb" => "dsb sy",
                "dmb" => "dmb sy",
                _ => name,
            };
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"{instr}\", \"~{{memory}}\"()"
            );
            Ok("0".into())
        }
        ("cpu", "mrs") => {
            check_arity("cpu.mrs", args.len(), 1)?;
            let reg_name = match &args[0] {
                Expr::Str(s) => s.text().into_owned(),
                Expr::ByteStr(bs) => String::from_utf8_lossy(bs).trim_end_matches('\0').to_string(),
                _ => return Err("freestanding: cpu.mrs(sysreg) expects a constant register name like b\"CurrentEL\" or \"CurrentEL\"".into()),
            };
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {r} = call i64 asm sideeffect \"mrs $0, {reg_name}\", \"=r\"()"
            );
            Ok(r)
        }
        ("cpu", "msr") => {
            check_arity("cpu.msr", args.len(), 2)?;
            let reg_name = match &args[0] {
                Expr::Str(s) => s.text().into_owned(),
                Expr::ByteStr(bs) => String::from_utf8_lossy(bs).trim_end_matches('\0').to_string(),
                _ => return Err("freestanding: cpu.msr(sysreg, val) expects a constant register name".into()),
            };
            let val = gen_expr(&args[1], ctx, out)?;
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"msr {reg_name}, $0\", \"r,~{{memory}}\"(i64 {val})"
            );
            Ok("0".into())
        }
        ("cpu", "csrr") => {
            check_arity("cpu.csrr", args.len(), 1)?;
            let csr = match &args[0] {
                Expr::Str(s) => s.text().into_owned(),
                Expr::ByteStr(bs) => String::from_utf8_lossy(bs).trim_end_matches('\0').to_string(),
                Expr::Int(n) => format!("{n}"),
                _ => return Err("freestanding: cpu.csrr expects a CSR name or number".into()),
            };
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {r} = call i64 asm sideeffect \"csrr $0, {csr}\", \"=r\"()"
            );
            Ok(r)
        }
        ("cpu", "csrw") => {
            check_arity("cpu.csrw", args.len(), 2)?;
            let csr = match &args[0] {
                Expr::Str(s) => s.text().into_owned(),
                Expr::ByteStr(bs) => String::from_utf8_lossy(bs).trim_end_matches('\0').to_string(),
                Expr::Int(n) => format!("{n}"),
                _ => return Err("freestanding: cpu.csrw expects a CSR name or number".into()),
            };
            let val = gen_expr(&args[1], ctx, out)?;
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"csrw {csr}, $0\", \"r,~{{memory}}\"(i64 {val})"
            );
            Ok("0".into())
        }
        ("cpu", "rdtsc") => {
            check_arity("cpu.rdtsc", args.len(), 0)?;
            let lo = ctx.reg();
            let hi = ctx.reg();
            let pair = ctx.reg();
            let lo64 = ctx.reg();
            let hi64 = ctx.reg();
            let hi_sh = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {pair} = call {{ i32, i32 }} asm sideeffect \"rdtsc\", \"={{ax}},={{dx}},~{{dirflag}},~{{fpsr}},~{{flags}}\"()"
            );
            let _ = writeln!(out, "  {lo} = extractvalue {{ i32, i32 }} {pair}, 0");
            let _ = writeln!(out, "  {hi} = extractvalue {{ i32, i32 }} {pair}, 1");
            let _ = writeln!(out, "  {lo64} = zext i32 {lo} to i64");
            let _ = writeln!(out, "  {hi64} = zext i32 {hi} to i64");
            let _ = writeln!(out, "  {hi_sh} = shl i64 {hi64}, 32");
            let _ = writeln!(out, "  {r} = or i64 {hi_sh}, {lo64}");
            Ok(r)
        }
        ("cpu", "rdmsr") => {
            check_arity("cpu.rdmsr", args.len(), 1)?;
            let msr = gen_expr(&args[0], ctx, out)?;
            let m32 = ctx.reg();
            let _ = writeln!(out, "  {m32} = trunc i64 {msr} to i32");
            let pair = ctx.reg();
            let lo = ctx.reg();
            let hi = ctx.reg();
            let lo64 = ctx.reg();
            let hi64 = ctx.reg();
            let hi_sh = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {pair} = call {{ i32, i32 }} asm sideeffect \"rdmsr\", \"={{ax}},={{dx}},{{cx}},~{{dirflag}},~{{fpsr}},~{{flags}}\"(i32 {m32})"
            );
            let _ = writeln!(out, "  {lo} = extractvalue {{ i32, i32 }} {pair}, 0");
            let _ = writeln!(out, "  {hi} = extractvalue {{ i32, i32 }} {pair}, 1");
            let _ = writeln!(out, "  {lo64} = zext i32 {lo} to i64");
            let _ = writeln!(out, "  {hi64} = zext i32 {hi} to i64");
            let _ = writeln!(out, "  {hi_sh} = shl i64 {hi64}, 32");
            let _ = writeln!(out, "  {r} = or i64 {hi_sh}, {lo64}");
            Ok(r)
        }
        ("cpu", "wrmsr") => {
            check_arity("cpu.wrmsr", args.len(), 2)?;
            let msr = gen_expr(&args[0], ctx, out)?;
            let val = gen_expr(&args[1], ctx, out)?;
            let m32 = ctx.reg();
            let lo32 = ctx.reg();
            let hi64 = ctx.reg();
            let hi32 = ctx.reg();
            let _ = writeln!(out, "  {m32} = trunc i64 {msr} to i32");
            let _ = writeln!(out, "  {lo32} = trunc i64 {val} to i32");
            let _ = writeln!(out, "  {hi64} = lshr i64 {val}, 32");
            let _ = writeln!(out, "  {hi32} = trunc i64 {hi64} to i32");
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"wrmsr\", \"{{cx}},{{ax}},{{dx}},~{{dirflag}},~{{fpsr}},~{{flags}}\"(i32 {m32}, i32 {lo32}, i32 {hi32})"
            );
            Ok("0".into())
        }
        ("cpu", "read_cr0" | "read_cr2" | "read_cr3" | "read_cr4") => {
            check_arity(&format!("cpu.{name}"), args.len(), 0)?;
            let reg = &name[5..];
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {r} = call i64 asm sideeffect \"mov %{reg}, $0\", \"=r,~{{dirflag}},~{{fpsr}},~{{flags}}\"()"
            );
            Ok(r)
        }
        ("cpu", "write_cr0" | "write_cr3" | "write_cr4") => {
            check_arity(&format!("cpu.{name}"), args.len(), 1)?;
            let reg = &name[6..];
            let val = gen_expr(&args[0], ctx, out)?;
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"mov $0, %{reg}\", \"r,~{{memory}},~{{dirflag}},~{{fpsr}},~{{flags}}\"(i64 {val})"
            );
            Ok("0".into())
        }
        ("cpu", "invlpg") => {
            check_arity("cpu.invlpg", args.len(), 1)?;
            let addr = gen_expr(&args[0], ctx, out)?;
            let p = int_to_ptr(&addr, ctx, out);
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"invlpg ($0)\", \"r,~{{memory}}\"(ptr {p})"
            );
            Ok("0".into())
        }
        ("cpu", "lgdt" | "lidt") => {
            check_arity(&format!("cpu.{name}"), args.len(), 1)?;
            let addr = gen_expr(&args[0], ctx, out)?;
            let p = int_to_ptr(&addr, ctx, out);
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"{name} ($0)\", \"r,~{{memory}}\"(ptr {p})"
            );
            Ok("0".into())
        }
        ("cpu", "cpuid") => {
            check_arity("cpu.cpuid", args.len(), 3)?;
            let leaf = gen_expr(&args[0], ctx, out)?;
            let sub = gen_expr(&args[1], ctx, out)?;
            let outp = gen_expr(&args[2], ctx, out)?;
            let l32 = ctx.reg();
            let s32 = ctx.reg();
            let p = int_to_ptr(&outp, ctx, out);
            let _ = writeln!(out, "  {l32} = trunc i64 {leaf} to i32");
            let _ = writeln!(out, "  {s32} = trunc i64 {sub} to i32");
            let q = ctx.reg();
            let _ = writeln!(
                out,
                "  {q} = call {{ i32, i32, i32, i32 }} asm sideeffect \"cpuid\", \"={{ax}},={{bx}},={{cx}},={{dx}},{{ax}},{{cx}},~{{dirflag}},~{{fpsr}},~{{flags}}\"(i32 {l32}, i32 {s32})"
            );
            for idx in 0..4 {
                let v = ctx.reg();
                let gp = ctx.reg();
                let _ = writeln!(out, "  {v} = extractvalue {{ i32, i32, i32, i32 }} {q}, {idx}");
                let _ = writeln!(out, "  {gp} = getelementptr i32, ptr {p}, i64 {idx}");
                let _ = writeln!(out, "  store i32 {v}, ptr {gp}, align 4");
            }
            Ok("0".into())
        }
        ("atomic", _) => gen_fs_atomic(name, args, ctx, out),
        ("io", "in8" | "in16" | "in32") => {
            check_arity(&format!("io.{name}"), args.len(), 1)?;
            let port = gen_expr(&args[0], ctx, out)?;
            let p16 = ctx.reg();
            let _ = writeln!(out, "  {p16} = trunc i64 {port} to i16");
            let raw = ctx.reg();
            let (ty, op, reg) = match name {
                "in8" => ("i8", "inb", "{al}"),
                "in16" => ("i16", "inw", "{ax}"),
                _ => ("i32", "inl", "{eax}"),
            };
            let _ = writeln!(
                out,
                "  {raw} = call {ty} asm sideeffect \"{op} $1, $0\", \"={reg},{{dx}},~{{dirflag}},~{{fpsr}},~{{flags}}\"(i16 {p16})"
            );
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = zext {ty} {raw} to i64");
            Ok(r)
        }
        ("io", "out8" | "out16" | "out32") => {
            check_arity(&format!("io.{name}"), args.len(), 2)?;
            let port = gen_expr(&args[0], ctx, out)?;
            let val = gen_expr(&args[1], ctx, out)?;
            let p16 = ctx.reg();
            let _ = writeln!(out, "  {p16} = trunc i64 {port} to i16");
            let (ty, op, reg) = match name {
                "out8" => ("i8", "outb", "{al}"),
                "out16" => ("i16", "outw", "{ax}"),
                _ => ("i32", "outl", "{eax}"),
            };
            let v = ctx.reg();
            let _ = writeln!(out, "  {v} = trunc i64 {val} to {ty}");
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"{op} $0, $1\", \"{reg},{{dx}},~{{dirflag}},~{{fpsr}},~{{flags}}\"({ty} {v}, i16 {p16})"
            );
            Ok("0".into())
        }
        ("mem", "null") => {
            check_arity("mem.null", args.len(), 0)?;
            Ok("0".into())
        }
        ("mem", "fence") => {
            check_arity("mem.fence", args.len(), 0)?;
            out.push_str("  fence seq_cst\n");
            Ok("0".into())
        }
        ("mem", "ptr_add") => {
            check_arity("mem.ptr_add", args.len(), 2)?;
            let p = gen_expr(&args[0], ctx, out)?;
            let off = gen_expr(&args[1], ctx, out)?;
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = add i64 {p}, {off}");
            Ok(r)
        }
        ("mem", "ptr_sub") => {
            check_arity("mem.ptr_sub", args.len(), 2)?;
            let a = gen_expr(&args[0], ctx, out)?;
            let b = gen_expr(&args[1], ctx, out)?;
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = sub i64 {a}, {b}");
            Ok(r)
        }
        ("mem", "zero") => {
            check_arity("mem.zero", args.len(), 2)?;
            let d = gen_expr(&args[0], ctx, out)?;
            let n = gen_expr(&args[1], ctx, out)?;
            let dp = int_to_ptr(&d, ctx, out);
            let pos = ctx.reg();
            let _ = writeln!(out, "  {pos} = icmp sgt i64 {n}, 0");
            let sz64 = ctx.reg();
            let _ = writeln!(out, "  {sz64} = select i1 {pos}, i64 {n}, i64 0");
            let pty = ctx.ptr_int_ty();
            let sz = if ctx.ptr_size == 4 {
                let t = ctx.reg();
                let _ = writeln!(out, "  {t} = trunc i64 {sz64} to i32");
                t
            } else {
                sz64
            };
            let sym = format!("llvm.memset.p0.{pty}");
            ctx.need(&sym, &format!("void @{sym}(ptr, i8, {pty}, i1)"));
            let _ = writeln!(out, "  call void @{sym}(ptr {dp}, i8 0, {pty} {sz}, i1 false)");
            Ok("0".into())
        }
        ("mem", "copy") => {
            check_arity("mem.copy", args.len(), 3)?;
            let d = gen_expr(&args[0], ctx, out)?;
            let s = gen_expr(&args[1], ctx, out)?;
            let n = gen_expr(&args[2], ctx, out)?;
            let dp = int_to_ptr(&d, ctx, out);
            let sp = int_to_ptr(&s, ctx, out);
            let pos = ctx.reg();
            let _ = writeln!(out, "  {pos} = icmp sgt i64 {n}, 0");
            let sz64 = ctx.reg();
            let _ = writeln!(out, "  {sz64} = select i1 {pos}, i64 {n}, i64 0");
            let pty = ctx.ptr_int_ty();
            let sz = if ctx.ptr_size == 4 {
                let t = ctx.reg();
                let _ = writeln!(out, "  {t} = trunc i64 {sz64} to i32");
                t
            } else {
                sz64
            };
            let sym = format!("llvm.memmove.p0.p0.{pty}");
            ctx.need(&sym, &format!("void @{sym}(ptr, ptr, {pty}, i1)"));
            let _ = writeln!(out, "  call void @{sym}(ptr {dp}, ptr {sp}, {pty} {sz}, i1 false)");
            Ok("0".into())
        }
        ("mem", "set") => {
            check_arity("mem.set", args.len(), 3)?;
            let d = gen_expr(&args[0], ctx, out)?;
            let b = gen_expr(&args[1], ctx, out)?;
            let n = gen_expr(&args[2], ctx, out)?;
            let dp = int_to_ptr(&d, ctx, out);
            let b8 = ctx.reg();
            let _ = writeln!(out, "  {b8} = trunc i64 {b} to i8");
            let pos = ctx.reg();
            let _ = writeln!(out, "  {pos} = icmp sgt i64 {n}, 0");
            let sz64 = ctx.reg();
            let _ = writeln!(out, "  {sz64} = select i1 {pos}, i64 {n}, i64 0");
            let pty = ctx.ptr_int_ty();
            let sz = if ctx.ptr_size == 4 {
                let t = ctx.reg();
                let _ = writeln!(out, "  {t} = trunc i64 {sz64} to i32");
                t
            } else {
                sz64
            };
            let sym = format!("llvm.memset.p0.{pty}");
            ctx.need(&sym, &format!("void @{sym}(ptr, i8, {pty}, i1)"));
            let _ = writeln!(out, "  call void @{sym}(ptr {dp}, i8 {b8}, {pty} {sz}, i1 false)");
            Ok("0".into())
        }
        ("bits", "get") => {
            check_arity("bits.get", args.len(), 2)?;
            let v = gen_expr(&args[0], ctx, out)?;
            let b = gen_expr(&args[1], ctx, out)?;
            let sh = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {sh} = lshr i64 {v}, {b}");
            let _ = writeln!(out, "  {r} = and i64 {sh}, 1");
            Ok(r)
        }
        ("bits", "set") => {
            check_arity("bits.set", args.len(), 2)?;
            let v = gen_expr(&args[0], ctx, out)?;
            let b = gen_expr(&args[1], ctx, out)?;
            let mask = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {mask} = shl i64 1, {b}");
            let _ = writeln!(out, "  {r} = or i64 {v}, {mask}");
            Ok(r)
        }
        ("bits", "clear") => {
            check_arity("bits.clear", args.len(), 2)?;
            let v = gen_expr(&args[0], ctx, out)?;
            let b = gen_expr(&args[1], ctx, out)?;
            let mask = ctx.reg();
            let inv = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {mask} = shl i64 1, {b}");
            let _ = writeln!(out, "  {inv} = xor i64 {mask}, -1");
            let _ = writeln!(out, "  {r} = and i64 {v}, {inv}");
            Ok(r)
        }
        ("bits", "toggle") => {
            check_arity("bits.toggle", args.len(), 2)?;
            let v = gen_expr(&args[0], ctx, out)?;
            let b = gen_expr(&args[1], ctx, out)?;
            let mask = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {mask} = shl i64 1, {b}");
            let _ = writeln!(out, "  {r} = xor i64 {v}, {mask}");
            Ok(r)
        }
        ("bits", "extract") => {
            check_arity("bits.extract", args.len(), 3)?;
            let v = gen_expr(&args[0], ctx, out)?;
            let bit = gen_expr(&args[1], ctx, out)?;
            let width = gen_expr(&args[2], ctx, out)?;
            let sh = ctx.reg();
            let wm = ctx.reg();
            let mask = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {sh} = lshr i64 {v}, {bit}");
            let _ = writeln!(out, "  {wm} = shl i64 1, {width}");
            let _ = writeln!(out, "  {mask} = sub i64 {wm}, 1");
            let _ = writeln!(out, "  {r} = and i64 {sh}, {mask}");
            Ok(r)
        }
        ("bits", "insert") => {
            check_arity("bits.insert", args.len(), 4)?;
            let v = gen_expr(&args[0], ctx, out)?;
            let bit = gen_expr(&args[1], ctx, out)?;
            let width = gen_expr(&args[2], ctx, out)?;
            let field = gen_expr(&args[3], ctx, out)?;
            let wm = ctx.reg();
            let mask = ctx.reg();
            let smask = ctx.reg();
            let nmask = ctx.reg();
            let cleared = ctx.reg();
            let masked_f = ctx.reg();
            let shifted_f = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {wm} = shl i64 1, {width}");
            let _ = writeln!(out, "  {mask} = sub i64 {wm}, 1");
            let _ = writeln!(out, "  {smask} = shl i64 {mask}, {bit}");
            let _ = writeln!(out, "  {nmask} = xor i64 {smask}, -1");
            let _ = writeln!(out, "  {cleared} = and i64 {v}, {nmask}");
            let _ = writeln!(out, "  {masked_f} = and i64 {field}, {mask}");
            let _ = writeln!(out, "  {shifted_f} = shl i64 {masked_f}, {bit}");
            let _ = writeln!(out, "  {r} = or i64 {cleared}, {shifted_f}");
            Ok(r)
        }
        ("bits", "popcount") => {
            check_arity("bits.popcount", args.len(), 1)?;
            ctx.need("llvm.ctpop.i64", "i64 @llvm.ctpop.i64(i64)");
            let v = gen_expr(&args[0], ctx, out)?;
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = call i64 @llvm.ctpop.i64(i64 {v})");
            Ok(r)
        }
        ("mem", "alloc") if ctx.alloc_fn.is_some() => {
            check_arity("mem.alloc", args.len(), 1)?;
            let sz = gen_expr(&args[0], ctx, out)?;
            let afn = ctx.alloc_fn.unwrap();
            let r = ctx.reg();
            if afn.contains("__") {
                let _ = writeln!(out, "  {r} = call i64 @{afn}(i64 0, i64 {sz})");
            } else {
                let _ = writeln!(out, "  {r} = call i64 @{afn}(i64 {sz})");
            }
            Ok(r)
        }
        ("mem", "free") if ctx.free_fn.is_some() => {
            check_arity("mem.free", args.len(), 1)?;
            let p = gen_expr(&args[0], ctx, out)?;
            let ffn = ctx.free_fn.unwrap();
            let r = ctx.reg();
            if ffn.contains("__") {
                let _ = writeln!(out, "  {r} = call i64 @{ffn}(i64 0, i64 {p})");
            } else {
                let _ = writeln!(out, "  {r} = call i64 @{ffn}(i64 {p})");
            }
            Ok(r)
        }
        ("mem", "alloc" | "realloc" | "free" | "alloc_aligned" | "free_aligned" | "virtual_alloc" | "virtual_free") => {
            Err(format!("freestanding build: mem.{name} requires a heap allocator (define `@global_allocator`) and is unavailable without a runtime"))
        }
        ("mem", _) => {
            if let Some(ty) = name.strip_prefix("vread_").or_else(|| name.strip_prefix("read_")) {
                check_arity(&format!("mem.{name}"), args.len(), 1)?;
                let volatile = name.starts_with("vread_");
                let vol = if volatile { " volatile" } else { "" };
                let align = if volatile { "" } else { ", align 1" };
                let a = gen_expr(&args[0], ctx, out)?;
                let p = int_to_ptr(&a, ctx, out);
                match ty {
                    "i8" | "u8" => {
                        let v = ctx.reg();
                        let _ = writeln!(out, "  {v} = load{vol} i8, ptr {p}{align}");
                        let r = ctx.reg();
                        let op = if ty == "i8" { "sext" } else { "zext" };
                        let _ = writeln!(out, "  {r} = {op} i8 {v} to i64");
                        return Ok(r);
                    }
                    "i16" | "u16" => {
                        let v = ctx.reg();
                        let _ = writeln!(out, "  {v} = load{vol} i16, ptr {p}{align}");
                        let r = ctx.reg();
                        let op = if ty == "i16" { "sext" } else { "zext" };
                        let _ = writeln!(out, "  {r} = {op} i16 {v} to i64");
                        return Ok(r);
                    }
                    "i32" | "u32" => {
                        let v = ctx.reg();
                        let _ = writeln!(out, "  {v} = load{vol} i32, ptr {p}{align}");
                        let r = ctx.reg();
                        let op = if ty == "i32" { "sext" } else { "zext" };
                        let _ = writeln!(out, "  {r} = {op} i32 {v} to i64");
                        return Ok(r);
                    }
                    "i64" | "u64" => {
                        let v = ctx.reg();
                        let _ = writeln!(out, "  {v} = load{vol} i64, ptr {p}{align}");
                        return Ok(v);
                    }
                    "ptr" => {
                        let v = ctx.reg();
                        let _ = writeln!(out, "  {v} = load{vol} ptr, ptr {p}{align}");
                        return Ok(ptr_to_int(&v, ctx, out));
                    }
                    _ => {}
                }
            }
            if let Some(ty) = name.strip_prefix("vwrite_").or_else(|| name.strip_prefix("write_")) {
                check_arity(&format!("mem.{name}"), args.len(), 2)?;
                let volatile = name.starts_with("vwrite_");
                let vol = if volatile { " volatile" } else { "" };
                let align = if volatile { "" } else { ", align 1" };
                let a = gen_expr(&args[0], ctx, out)?;
                let val = gen_expr(&args[1], ctx, out)?;
                let p = int_to_ptr(&a, ctx, out);
                match ty {
                    "i8" | "u8" => {
                        let t = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {val} to i8");
                        let _ = writeln!(out, "  store{vol} i8 {t}, ptr {p}{align}");
                        return Ok("0".into());
                    }
                    "i16" | "u16" => {
                        let t = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {val} to i16");
                        let _ = writeln!(out, "  store{vol} i16 {t}, ptr {p}{align}");
                        return Ok("0".into());
                    }
                    "i32" | "u32" => {
                        let t = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {val} to i32");
                        let _ = writeln!(out, "  store{vol} i32 {t}, ptr {p}{align}");
                        return Ok("0".into());
                    }
                    "i64" | "u64" => {
                        let _ = writeln!(out, "  store{vol} i64 {val}, ptr {p}{align}");
                        return Ok("0".into());
                    }
                    "ptr" => {
                        let pv = int_to_ptr(&val, ctx, out);
                        let _ = writeln!(out, "  store{vol} ptr {pv}, ptr {p}{align}");
                        return Ok("0".into());
                    }
                    _ => {}
                }
            }
            Err(format!("freestanding: unsupported intrinsic 'mem.{name}'"))
        }
        _ => Err(format!("freestanding: unsupported method call '{module}.{name}'")),
    }
}

pub(super) fn gen_fs_atomic(
    name: &str,
    args: &[Expr],
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<String, String> {
    match name {
        "fence" | "fence_seq_cst" => {
            check_arity("atomic.fence", args.len(), 0)?;
            out.push_str("  fence seq_cst\n");
            return Ok("0".into());
        }
        "fence_acquire" | "fence_relaxed" => {
            check_arity(&format!("atomic.{name}"), args.len(), 0)?;
            out.push_str("  fence acquire\n");
            return Ok("0".into());
        }
        "fence_release" => {
            check_arity(&format!("atomic.{name}"), args.len(), 0)?;
            out.push_str("  fence release\n");
            return Ok("0".into());
        }
        "fence_acq_rel" => {
            check_arity(&format!("atomic.{name}"), args.len(), 0)?;
            out.push_str("  fence acq_rel\n");
            return Ok("0".into());
        }
        _ => {}
    }
    let (no_ord, explicit_ord) = if let Some(b) = name.strip_suffix("_relaxed") {
        (b, Some("monotonic"))
    } else if let Some(b) = name.strip_suffix("_acquire") {
        (b, Some("acquire"))
    } else if let Some(b) = name.strip_suffix("_release") {
        (b, Some("release"))
    } else if let Some(b) = name.strip_suffix("_acq_rel") {
        (b, Some("acq_rel"))
    } else if let Some(b) = name.strip_suffix("_seq_cst") {
        (b, Some("seq_cst"))
    } else {
        (name, None)
    };
    let (base, ty, align, is_unsigned, bits): (&str, &str, usize, bool, u32) =
        if let Some(b) = no_ord.strip_suffix("_u8") {
            (b, "i8", 1, true, 8)
        } else if let Some(b) = no_ord.strip_suffix("_i8") {
            (b, "i8", 1, false, 8)
        } else if let Some(b) = no_ord.strip_suffix("_u16") {
            (b, "i16", 2, true, 16)
        } else if let Some(b) = no_ord.strip_suffix("_i16") {
            (b, "i16", 2, false, 16)
        } else if let Some(b) = no_ord.strip_suffix("_u32") {
            (b, "i32", 4, true, 32)
        } else if let Some(b) = no_ord.strip_suffix("_i32") {
            (b, "i32", 4, false, 32)
        } else if let Some(b) = no_ord.strip_suffix("_u64") {
            (b, "i64", 8, true, 64)
        } else if let Some(b) = no_ord.strip_suffix("_i64") {
            (b, "i64", 8, false, 64)
        } else {
            (no_ord, "i64", 8, false, 64)
        };

    match base {
        "load" => {
            check_arity(&format!("atomic.{name}"), args.len(), 1)?;
            let ord = explicit_ord.unwrap_or("seq_cst");
            let a = gen_expr(&args[0], ctx, out)?;
            let p = int_to_ptr(&a, ctx, out);
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = load atomic {ty}, ptr {p} {ord}, align {align}");
            if bits < 64 {
                let z = ctx.reg();
                let op = if is_unsigned { "zext" } else { "sext" };
                let _ = writeln!(out, "  {z} = {op} {ty} {r} to i64");
                Ok(z)
            } else {
                Ok(r)
            }
        }
        "store" => {
            check_arity(&format!("atomic.{name}"), args.len(), 2)?;
            let ord = explicit_ord.unwrap_or("seq_cst");
            let a = gen_expr(&args[0], ctx, out)?;
            let v = gen_expr(&args[1], ctx, out)?;
            let p = int_to_ptr(&a, ctx, out);
            let sv = if bits < 64 {
                let t = ctx.reg();
                let _ = writeln!(out, "  {t} = trunc i64 {v} to {ty}");
                t
            } else {
                v
            };
            let _ = writeln!(out, "  store atomic {ty} {sv}, ptr {p} {ord}, align {align}");
            Ok("0".into())
        }
        "add" | "fetch_add" | "sub" | "fetch_sub" | "fetch_and" | "fetch_or" | "fetch_xor" | "xchg" => {
            check_arity(&format!("atomic.{name}"), args.len(), 2)?;
            let ord = explicit_ord.unwrap_or("seq_cst");
            let rmw_op = match base {
                "add" | "fetch_add" => "add",
                "sub" | "fetch_sub" => "sub",
                "fetch_and" => "and",
                "fetch_or" => "or",
                "fetch_xor" => "xor",
                _ => "xchg",
            };
            let a = gen_expr(&args[0], ctx, out)?;
            let v = gen_expr(&args[1], ctx, out)?;
            let p = int_to_ptr(&a, ctx, out);
            let av = if bits < 64 {
                let t = ctx.reg();
                let _ = writeln!(out, "  {t} = trunc i64 {v} to {ty}");
                t
            } else {
                v
            };
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {r} = atomicrmw {rmw_op} ptr {p}, {ty} {av} {ord}, align {align}"
            );
            if bits < 64 {
                let z = ctx.reg();
                let op = if is_unsigned { "zext" } else { "sext" };
                let _ = writeln!(out, "  {z} = {op} {ty} {r} to i64");
                Ok(z)
            } else {
                Ok(r)
            }
        }
        "cas" => {
            check_arity(&format!("atomic.{name}"), args.len(), 3)?;
            let succ_ord = explicit_ord.unwrap_or("seq_cst");
            let fail_ord = match succ_ord {
                "monotonic" | "release" => "monotonic",
                "acq_rel" | "acquire" => "acquire",
                _ => "seq_cst",
            };
            let a = gen_expr(&args[0], ctx, out)?;
            let exp = gen_expr(&args[1], ctx, out)?;
            let newv = gen_expr(&args[2], ctx, out)?;
            let p = int_to_ptr(&a, ctx, out);
            let (ev, nv) = if bits < 64 {
                let t1 = ctx.reg();
                let t2 = ctx.reg();
                let _ = writeln!(out, "  {t1} = trunc i64 {exp} to {ty}");
                let _ = writeln!(out, "  {t2} = trunc i64 {newv} to {ty}");
                (t1, t2)
            } else {
                (exp, newv)
            };
            let pair = ctx.reg();
            let ok = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {pair} = cmpxchg ptr {p}, {ty} {ev}, {ty} {nv} {succ_ord} {fail_ord}, align {align}"
            );
            let _ = writeln!(out, "  {ok} = extractvalue {{ {ty}, i1 }} {pair}, 1");
            let _ = writeln!(out, "  {r} = zext i1 {ok} to i64");
            Ok(r)
        }
        _ => Err(format!("freestanding: unsupported atomic intrinsic 'atomic.{name}'")),
    }
}
