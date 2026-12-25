//! `@nogc` functions: slices, SIMD and memory.

use super::*;

#[test]
fn nogc_rejects_allocating_constructs_and_lowers_unboxed() {
    for bad in [
        "@nogc\nfn bad() -> i64:\n    let xs = [1, 2, 3]\n    return 0\nfn main():\n    bad()\n",
        "@nogc\nfn bad(n: i64) -> i64:\n    let s = f\"v={n}\"\n    return 0\nfn main():\n    bad(1)\n",
        "fn managed() -> int:\n    return 1\n@nogc\nfn bad() -> i64:\n    return managed()\nfn main():\n    bad()\n",
    ] {
        let prog = parse_program(bad).unwrap();
        let res = lumenc::nogc::check_program(&prog);
        assert!(res.is_err(), "expected @nogc rejection for:\n{bad}");
    }

    let ok_src = concat!(
        "repr(C) union U32Bits:\n",
        "    f: f32\n",
        "    u: u32\n",
        "@nogc\n",
        "@fastmath\n",
        "fn dot_pair(x: restrict *f32, y: restrict *f32, n: i64) -> f32:\n",
        "    mut s: f32 = 0.0\n",
        "    for i in 0..n:\n",
        "        s = s + x[i] * y[i]\n",
        "    return s\n",
        "fn main():\n",
        "    print(sizeof(U32Bits))\n",
    );
    let prog = parse_program(ok_src).unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    assert!(ir.contains("define float @lmc_dot_pair(ptr noalias %a0, ptr noalias %a1, i64 %a2)"));
    assert!(ir.contains("fmul fast float"));
    assert!(ir.contains("fadd fast float"));
}

#[test]
fn nogc_fastmath_autovectorizes_to_avx2_fma() {
    let Some(clang) = lumenc::llvm::find_clang() else {
        return;
    };
    let src = concat!(
        "@nogc\n",
        "@fastmath\n",
        "fn saxpy_kernel(a: f32, x: restrict *f32, y: restrict *f32, n: i64):\n",
        "    for i in 0..n:\n",
        "        y[i] = a * x[i] + y[i]\n",
        "fn main():\n",
        "    print(0)\n",
    );
    let prog = parse_program(src).unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new()
        .generate_for_target(&prog, "x86_64-unknown-linux-gnu")
        .unwrap();
    let dir = temp_dir();
    let ll = dir.join("lumen_test_saxpy_avx2.ll");
    let asm = dir.join("lumen_test_saxpy_avx2.s");
    std::fs::write(&ll, &ir).unwrap();
    let out = std::process::Command::new(&clang.program)
        .args([
            "-target",
            "x86_64-unknown-linux-gnu",
            "-x",
            "ir",
            &ll.to_string_lossy(),
            "-O3",
            "-march=haswell",
            "-ffast-math",
            "-S",
            "-o",
            &asm.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "clang failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let s = std::fs::read_to_string(&asm).unwrap();
    let _ = std::fs::remove_file(&ll);
    let _ = std::fs::remove_file(&asm);
    assert!(
        s.contains("ymm") && (s.contains("vfmadd") || s.contains("vmulps")),
        "expected AVX2 YMM vectorized instructions in saxpy assembly"
    );
}

#[test]
fn nogc_slices_and_simd_vectors_execute_natively() {
    let Some(clang) = lumenc::llvm::find_clang() else {
        return;
    };
    let Some(_lld) = lumenc::llvm::find_lld() else {
        return;
    };
    let src = concat!(
        "import mem\n",
        "import simd\n",
        "@nogc\n",
        "@inline\n",
        "fn twice(x: i64) -> i64:\n",
        "    return x * 2\n",
        "@nogc\n",
        "@fastmath\n",
        "fn sum_slice_fma(xs: []f32) -> i64:\n",
        "    let va: f32x8 = simd.load_f32x8(xs.ptr)\n",
        "    let vb: f32x8 = simd.splat_f32x8(2.0)\n",
        "    let vc: f32x8 = simd.splat_f32x8(1.0)\n",
        "    let vr: f32x8 = simd.fma_f32x8(va, vb, vc) + vb\n",
        "    let total: f32 = simd.hsum_f32x8(vr)\n",
        "    return int(total) + xs.len\n",
        "@nogc\n",
        "fn bench_slice() -> i64:\n",
        "    let raw: *f32 = mem.alloc(32)\n",
        "    let xs: []f32 = slice(raw, 8)\n",
        "    for i in 0..8:\n",
        "        xs[i] = 1.5\n",
        "    let res: i64 = sum_slice_fma(xs) + twice(len(xs))\n",
        "    mem.free(raw)\n",
        "    return res\n",
        "fn main():\n",
        "    print(bench_slice())\n",
    );
    let prog = parse_program(src).unwrap();
    let mut gen = lumenc::llvmgen::LlvmGen::new();
    if !cfg!(windows) {
        gen = gen.with_target(&format!("{}-unknown-linux-gnu", std::env::consts::ARCH));
    }
    let ir = gen.generate(&prog).unwrap();
    assert!(ir.contains("<8 x float>"), "expected <8 x float> in IR");
    assert!(ir.contains("llvm.fma.v8f32"), "expected fma.v8f32 in IR");
    assert!(
        ir.contains("llvm.vector.reduce.fadd.v8f32"),
        "expected vector.reduce.fadd.v8f32 in IR"
    );
    assert!(ir.contains("{ ptr, i64 }"), "expected slice fat pointer in IR");

    let exe = temp_dir().join("lumen_test_slice_simd.exe");
    let ll = temp_dir().join("lumen_test_slice_simd.ll");
    let rt = temp_dir().join("lumen_test_slice_simd_rt.c");
    std::fs::write(&ll, &ir).unwrap();
    std::fs::write(&rt, lumenc::runtime_source::RUNTIME).unwrap();
    let mut command = std::process::Command::new(&clang.program);
    command.args([
        "-O3",
        "-march=native",
        "-ffast-math",
        "-fuse-ld=lld",
        "-Wno-override-module",
        "-o",
        &exe.to_string_lossy(),
        &ll.to_string_lossy(),
        &rt.to_string_lossy(),
        "-lm",
    ]);
    if cfg!(windows) {
        command.arg("-lws2_32");
    } else {
        command.args(["-lpthread", "-ldl"]);
    }
    let linked = command.output().unwrap();
    assert!(linked.status.success(), "clang link failed: {}", String::from_utf8_lossy(&linked.stderr));
    let out = std::process::Command::new(&exe).output().unwrap();
    let _ = std::fs::remove_file(&exe);
    let _ = std::fs::remove_file(&ll);
    let _ = std::fs::remove_file(&rt);
    assert!(out.status.success());
    // Each of 8 lanes: (1.5 * 2.0 + 1.0) + 2.0 = 6.0 -> hsum = 48.0 -> + len(8) + twice(8) = 72
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "72");
}

#[test]
fn readonly_list_iteration_uses_fast_ptr_path() {
    let src = concat!(
        "fn sum_ro(xs):\n",
        "    let acc = 0\n",
        "    for x in xs:\n",
        "        acc = acc + x\n",
        "    return acc\n",
        "fn main():\n",
        "    let nums = [10, 20, 30, 40]\n",
        "    print(sum_ro(nums))\n",
    );
    let prog = parse_program(src).unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    assert!(
        ir.contains("call i64 @lumen_list_len_fast"),
        "expected lumen_list_len_fast in readonly for-loop IR"
    );
    assert!(
        ir.contains("call ptr @lumen_list_items_ptr"),
        "expected lumen_list_items_ptr in readonly for-loop IR"
    );
}

#[test]
fn wave_e_systems_arena_mmap_bits_pub_import_and_lua_vm_mini() {
    let dir = temp_dir().join(format!("lumen_we_sys_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mmap_file = dir.join("mapped.bin").to_string_lossy().replace('\\', "/");

    std::fs::write(dir.join("leaf.lm"), "pub fn leaf_val() -> i64:\n    return 77\n").unwrap();
    std::fs::write(dir.join("reexp.lm"), "pub from .leaf import leaf_val\n").unwrap();
    let main_lm = dir.join("sys_main.lm");
    let src = [
        "import arena",
        "import mem",
        "import bits",
        "from .reexp import leaf_val",
        "fn main():",
        "    let ar = arena.new(256)",
        "    let p = arena.alloc(ar, 24)",
        "    mem.write_i64(p, 123456)",
        "    let u = arena.used(ar)",
        "    let v = mem.read_i64(p)",
        "    arena.free(ar)",
        &format!("    let mp = mem.mmap_rw(\"{mmap_file}\", 64)"),
        "    mem.write_i64(mp, 98765)",
        "    let msz = mem.mmap_size(mp)",
        "    mem.munmap(mp)",
        &format!("    let rp = mem.mmap_ro(\"{mmap_file}\")"),
        "    let rv = mem.read_i64(rp)",
        "    mem.munmap(rp)",
        "    let f16 = bits.f16_to_f32(bits.f32_to_f16(1.25))",
        "    let bf16 = bits.bf16_to_f32(bits.f32_to_bf16(3.5))",
        "    print(f\"{v}|{u}|{msz}|{rv}|{f16}|{bf16}|{leaf_val()}\")",
        "",
    ]
    .join("\n");
    std::fs::write(&main_lm, src).unwrap();
    let out = run_all_backends(&dir, &main_lm, "sys_main", true);
    assert_eq!(out.trim(), "123456|24|64|98765|1.25|3.5|77");

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let lua_vm = root.join("examples/lua_vm_mini.lm");
    let vm_out = run_all_backends(&dir, &lua_vm, "lua_vm_mini", false);
    assert_eq!(vm_out.trim(), "vm=5050 used=320 f=3.5 f16=1.5 bf16=2.5");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_e_nogc_union_and_dispatch_table_llvm() {
    let dir = temp_dir().join(format!("lumen_we_ng_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("nogc_dispatch.lm");
    let exe = dir.join("nogc_dispatch.exe");
    let src = concat!(
        "import bits\n",
        "repr(C) union Word:\n",
        "    i: i64\n",
        "    f: f64\n",
        "@nogc\n",
        "fn op0(x: i64) -> i64:\n",
        "    return x + 10\n",
        "@nogc\n",
        "fn op1(x: i64) -> i64:\n",
        "    return x * 3\n",
        "@nogc\n",
        "fn op2(x: i64) -> i64:\n",
        "    return x - 2\n",
        "@nogc\n",
        "fn run_vm(op: i64, x: i64) -> i64:\n",
        "    let tbl: [fn(i64) -> i64; 3] = [op0, op1, op2]\n",
        "    let r: i64 = 0\n",
        "    if likely(op >= 0):\n",
        "        if op == 0:\n",
        "            r = tbl[0](x)\n",
        "        elif op == 1:\n",
        "            r = tbl[1](x)\n",
        "        elif op == 2:\n",
        "            r = tbl[2](x)\n",
        "    let w: Word = zeroed()\n",
        "    w.f = 2.5\n",
        "    let raw: u64 = bits.f64_to_u64(w.f)\n",
        "    if raw == w.i as u64:\n",
        "        return r + 1\n",
        "    return r\n",
        "fn main():\n",
        "    print(run_vm(1, 7))\n",
    );
    std::fs::write(&lm, src).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let b = std::process::Command::new(lumen)
        .args([
            "build",
            &lm.to_string_lossy(),
            "--backend",
            "llvm",
            "-o",
            &exe.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        b.status.success(),
        "nogc llvm build failed: {}",
        String::from_utf8_lossy(&b.stderr)
    );
    let r = std::process::Command::new(&exe).output().unwrap();
    assert!(r.status.success());
    assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), "22");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_f_nogc_f16_bf16_execution() {
    let dir = temp_dir().join(format!("lumen_wf_f16_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("f16_bf16.lm");
    let exe = dir.join("f16_bf16.exe");
    let src = concat!(
        "import mem\n",
        "repr(C) struct HalfPair:\n",
        "    h: f16\n",
        "    b: bf16\n",
        "@nogc\n",
        "fn dot_half(hp: *f16, bp: *bf16, n: i64) -> f64:\n",
        "    let s: f64 = 0.0\n",
        "    for i in 0..n:\n",
        "        s = s + (hp[i] as f64) * (bp[i] as f64)\n",
        "    return s\n",
        "fn main():\n",
        "    let p = mem.alloc(32)\n",
        "    let hp: *f16 = p as *f16\n",
        "    let bp: *bf16 = mem.ptr_add(p, 16) as *bf16\n",
        "    hp[0] = 1.5\n",
        "    hp[1] = 2.0\n",
        "    bp[0] = 3.0\n",
        "    bp[1] = 4.5\n",
        "    let d = dot_half(hp, bp, 2)\n",
        "    mem.free(p)\n",
        "    print(f\"{sizeof(HalfPair)}|{d}\")\n",
    );
    std::fs::write(&lm, src).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let b = std::process::Command::new(lumen)
        .args([
            "build",
            &lm.to_string_lossy(),
            "--backend",
            "llvm",
            "-o",
            &exe.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        b.status.success(),
        "llvm build failed: {}",
        String::from_utf8_lossy(&b.stderr)
    );
    let r = std::process::Command::new(&exe).output().unwrap();
    assert!(r.status.success());
    assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), "4|13.5");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_k1_nogc_systems_and_simd() {
    let dir = temp_dir().join(format!("lumen_wave_k1_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);

    let lumen = std::path::PathBuf::from(env!("CARGO_BIN_EXE_lumen"));
    if !lumen.is_file() {
        panic!("lumen binary not built at {:?}", lumen);
    }
    if lumenc::llvm::find_clang().is_none() || lumenc::llvm::find_lld().is_none() {
        return;
    }

    let src = r#"
repr(C) struct Pair:
    a: i64
    b: i64

static KERNEL_PT: Pair = Pair(10, 20)
static TABLE: [i32; 4] = [3, 5, 7, 11]
pub static PUBLIC_VAL: i64 = 99

@nogc
extern "sysv64" fn sysv_helper(x: i64) -> i64:
    return x + 1

@nogc
fn make_pair(x: i64, y: i64) -> Pair:
    return Pair(x, y)

@nogc
fn sum_pair(p: Pair) -> i64:
    return p.a + p.b

@nogc
fn custom_alloc(sz: i64) -> ptr:
    return mem.alloc_aligned(sz, 16)

@nogc
fn custom_free(p: ptr):
    mem.free_aligned(p)

@nogc
fn test_all_nogc() -> i64:
    let p: Pair = make_pair(KERNEL_PT.a + 1, KERNEL_PT.b + 2)
    let psum: i64 = sum_pair(p)

    # Iterate fixed array & slice in @nogc
    mut arr_sum: i64 = 0
    for x in TABLE:
        arr_sum += x as i64
    let sl: []i32 = TABLE[1:3]
    mut sl_sum: i64 = 0
    for x in sl:
        sl_sum += x as i64

    # Expanded SIMD vectors & ops
    let v2: f64x2 = simd.splat_f64x2(4.0)
    let vsq: f64x2 = simd.sqrt_f64x2(v2)
    let h2: i64 = simd.hsum_f64x2(vsq) as i64

    let v16: f32x16 = simd.splat_f32x16(1.5 as f32)
    let h16: i64 = simd.hsum_f32x16(v16) as i64

    let va: f32x4 = simd.splat_f32x4(2.0 as f32)
    let vb: f32x4 = simd.insert_f32x4(va, 2, 10.0 as f32)
    let vmin: f32x4 = simd.min_f32x4(va, vb)
    let vmax: f32x4 = simd.max_f32x4(va, vb)
    let mlt: i32x4 = simd.cmp_lt_f32x4(va, vb)
    let sel: f32x4 = simd.select_f32x4(mlt, vmax, vmin)
    let shuf: f32x4 = simd.shuffle_f32x4(va, vb, 0, 4, 2, 6)
    let lane2: i64 = simd.extract_f32x4(sel, 2) as i64
    let sh_sum: i64 = simd.hsum_f32x4(shuf) as i64

    let vi8: i8x16 = simd.splat_i8x16(2 as i8)
    let i8sum: i64 = simd.hsum_i8x16(vi8) as i64

    # Gather / scatter
    let fbuf: *f32 = mem.alloc_aligned(64, 16)
    let idx: i32x4 = simd.insert_i32x4(simd.insert_i32x4(simd.insert_i32x4(simd.splat_i32x4(0 as i32), 1, 2 as i32), 2, 1 as i32), 3, 3 as i32)
    let vals: f32x4 = simd.insert_f32x4(simd.insert_f32x4(simd.splat_f32x4(1.0 as f32), 1, 2.0 as f32), 2, 3.0 as f32)
    simd.scatter_f32x4(fbuf, idx, vals)
    let gath: f32x4 = simd.gather_f32x4(fbuf, idx)
    let gsum: i64 = simd.hsum_f32x4(gath) as i64
    mem.free_aligned(fbuf)

    # Atomics: u8, u16, i128 & explicit memory ordering
    let abuf: ptr = mem.alloc_aligned(32, 16)
    mem.zero(abuf, 32)
    atomic.store_u8_relaxed(abuf, 5 as u8)
    let old8: u8 = atomic.fetch_add_u8_acq_rel(abuf, 7 as u8)
    let now8: u8 = atomic.load_u8_acquire(abuf)
    atomic.store_u16_release(mem.ptr_add(abuf, 2), 100 as u16)
    let cas_ok: bool = atomic.cas_u16_acq_rel(mem.ptr_add(abuf, 2), 100 as u16, 250 as u16)
    let now16: u16 = atomic.load_u16_relaxed(mem.ptr_add(abuf, 2))
    let p128: ptr = mem.ptr_add(abuf, 16)
    atomic.store_i128(p128, 1000 as i128)
    let old128: i128 = atomic.fetch_add_i128(p128, 234 as i128)
    let ok128: bool = atomic.cas_i128(p128, 1234 as i128, 2000 as i128)
    let now128: i128 = atomic.load_i128(p128)
    atomic.fence_acq_rel()
    mem.free_aligned(abuf)

    # Custom allocator + arena + math + bits
    let cp: ptr = mem.alloc_with(&custom_alloc, 64)
    mem.write_i64(cp, 777)
    let cv: i64 = mem.read_i64(cp)
    mem.free_with(&custom_free, cp)

    let ar: ptr = arena.new(256)
    let ap: ptr = arena.alloc(ar, 32)
    mem.write_i64(ap, 13)
    let used: i64 = arena.used(ar)
    let apv: i64 = mem.read_i64(ap)
    arena.free(ar)

    let half_v: f16 = 3.5 as f16
    let half_i: i64 = (half_v * (2.0 as f16)) as i64
    let pop: i64 = bits.popcount(0xF0F0) as i64
    let sq9: i64 = math.sqrt(81.0) as i64

    mut a_extra: i64 = 0
    let a0: i64 = asm("movq $2, $0; addq $3, $0; movq $2, $1; subq $3, $1", "=&r,=&r,r,r", 50, 8, &a_extra)

    if old8 != (5 as u8) or now8 != (12 as u8) or not cas_ok or now16 != (250 as u16):
        return -1
    if old128 != (1000 as i128) or not ok128 or now128 != (2000 as i128):
        return -2
    return psum + arr_sum + sl_sum + h2 + h16 + lane2 + sh_sum + i8sum + gsum + cv + used + apv + half_i + pop + sq9 + a0 + a_extra

fn main():
    print(test_all_nogc())
    print(PUBLIC_VAL)
"#;

    let main_path = dir.join("wave_k1.lm");
    std::fs::write(&main_path, src).unwrap();

    // Verify LLVM IR emits `sret`, `x86_64_sysvcc`, and ZERO boxing in @lmc_test_all_nogc. Win64
    // passes a large struct as a plain pointer to a copy; `byval` would put it on the stack.
    let compiled = lumenc::compile(src, &dir, false).unwrap();
    let mut gen = lumenc::llvmgen::LlvmGen::new();
    let ir = gen.generate(&compiled).unwrap();
    assert!(ir.contains("sret("), "missing sret in @nogc IR:\n{ir}");
    assert!(!ir.contains("byval("), "byval in Win64 @nogc IR:\n{ir}");
    assert!(ir.contains("x86_64_sysvcc"), "missing sysv64cc in IR:\n{ir}");
    let fn_ir = ir
        .split("define i64 @lmc_test_all_nogc")
        .nth(1)
        .and_then(|s| s.split("\n}\n").next())
        .expect("lmc_test_all_nogc IR");
    assert!(
        !fn_ir.contains("@lumen_from_int") && !fn_ir.contains("@lumen_to_int"),
        "@nogc function must never call boxing helpers:\n{fn_ir}"
    );

    let exe_path = dir.join("wave_k1_llvm.exe");
    let bld = std::process::Command::new(&lumen)
        .args([
            "build",
            &main_path.to_string_lossy(),
            "--backend",
            "llvm",
            "-o",
            &exe_path.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        bld.status.success(),
        "llvm build failed: {}",
        String::from_utf8_lossy(&bld.stderr)
    );
    let out = std::process::Command::new(&exe_path).output().unwrap();
    assert!(
        out.status.success(),
        "llvm run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // psum=33, arr_sum=26, sl_sum=12, h2=4, h16=24, lane2=10, sh_sum=16, i8sum=32,
    // gsum=7, cv=777, used=32, apv=13, half_i=7, pop=8, sq9=9, a0=58, a_extra=42
    // total = 33+26+12+4+24+10+16+32+7+777+32+13+7+8+9+58+42 = 1110
    let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    assert_eq!(stdout.trim(), "1110\n99");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A function-pointer parameter of a @nogc function only takes native code.
/// Naming a managed function there is a compile error (it could allocate),
/// and a closure value reaching it at run time is a reported error with the
/// line, not a call into a heap object (which used to segfault).
#[test]
fn nogc_fn_pointer_params_reject_managed_functions() {
    let dir = temp_dir().join(format!("lumen_nogc_fnptr_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let head = "@nogc\nfn sq(n: i64) -> i64:\n    return n * n\n\nfn managed(n: i64) -> i64:\n    let xs = [n]\n    return xs.len()\n\n@nogc\nfn apply(cb: fn(i64) -> i64, n: i64) -> i64:\n    return cb(n)\n\n";
    std::fs::write(dir.join("named.lm"), format!("{head}fn main():\n    print(apply(managed, 4))\n")).unwrap();
    std::fs::write(
        dir.join("value.lm"),
        format!("{head}fn main():\n    let f = sq\n    print(\"before\")\n    print(apply(f, 7))\n"),
    )
    .unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let exe = |n: &str| dir.join(format!("{n}{}", if cfg!(windows) { ".exe" } else { "" }));
    let named = std::process::Command::new(lumen)
        .args(["build", "named.lm", "--backend", "llvm", "-o"])
        .arg(exe("named"))
        .current_dir(&dir)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&named.stderr);
    assert!(!named.status.success(), "managed fn accepted: {err}");
    assert!(err.contains("cannot pass 'managed' to parameter 'cb' of @nogc fn 'apply'"), "{err}");
    assert!(err.contains("14 |"), "error names the line: {err}");

    let bld = std::process::Command::new(lumen)
        .args(["build", "value.lm", "--backend", "llvm", "-o"])
        .arg(exe("value"))
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(bld.status.success(), "{}", String::from_utf8_lossy(&bld.stderr));
    let out = std::process::Command::new(exe("value")).current_dir(&dir).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "before");
    assert!(err.contains("@nogc function pointer parameter"), "{err}");
    assert!(err.contains("value.lm:16:"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slices_name_the_native_build_when_the_program_is_run() {
    let source = "import mem\n@nogc\nfn count(p: *i64) -> i64:\n    let xs = slice(p, 4)\n    return xs.len\n\
        fn main():\n    let p = mem.alloc(32)\n    print(count(p))\n    mem.free(p)\n";
    let file = temp_dir().join("lumen_test_slice_run.lm");
    std::fs::write(&file, source).unwrap();
    for engine in ["--vm", "--interp"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"))
            .args(["run", engine])
            .arg(&file)
            .env("LUMEN_RUN_NATIVE", "0")
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{engine}");
        assert!(error.contains("lumen build --backend llvm"), "{engine}: {error}");
        assert!(error.contains("lumen_test_slice_run.lm:4"), "{engine}: {error}");
    }
}
