//! The same program on each engine, threads, faults and the GPU.

use super::*;

#[test]
fn native_logical_results_are_booleans() {
    let prog = parse_program("fn logic(a: bool, b: bool) -> bool:\n    return a and b\n").unwrap();
    let asm = lumenc::codegen::Codegen::new().generate(&prog).unwrap();
    let llvm = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    assert!(asm.contains("call lumen_bool"));
    assert!(llvm.contains("9221683186994511873") && llvm.contains("select i1"));
}

#[test]
fn llvm_list_mutators_use_void_abi() {
    let prog = parse_program(
        "fn main():\n    let xs = [1]\n    xs.push(2)\n    xs.insert(0, 3)\n    xs.reverse()\n    xs.sort()\n",
    )
    .unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    for sym in [
        "lumen_list_push",
        "lumen_list_insert",
        "lumen_list_reverse",
        "lumen_list_sort",
    ] {
        assert!(ir.contains(&format!("declare void @{sym}")));
        assert!(ir.contains(&format!("call void @{sym}")));
        assert!(!ir.contains(&format!("call i64 @{sym}")));
    }
}

#[test]
fn native_raw_integer_results_use_full_64_bits() {
    let prog = parse_program("fn add1(x: i64) -> i64:\n    return x + 1\n").unwrap();
    let asm = lumenc::codegen::Codegen::new().generate(&prog).unwrap();
    let raw = asm.split_once("lm_add1.raw:").unwrap().1;
    assert!(!raw.contains("sar rax, 16"));
}

#[test]
fn arena_analysis_rejects_list_insert() {
    let prog =
        parse_program("fn f():\n    let xs = [1]\n    xs.insert(0, 2)\n    return nil\n").unwrap();
    assert!(!lumenc::escape::analyze(&prog).contains(&("f".into(), "xs".into())));
}

#[test]
fn native_backends_reject_wrong_function_arity() {
    let prog = parse_program("fn f(a: i64) -> i64:\n    return a\nfn main():\n    f()\n").unwrap();
    assert!(lumenc::codegen::Codegen::new()
        .generate(&prog)
        .unwrap_err()
        .contains("argument"));
    assert!(lumenc::llvmgen::LlvmGen::new()
        .generate(&prog)
        .unwrap_err()
        .contains("argument"));
}

#[test]
fn mir_raw_calls_require_raw_callee_signature() {
    let prog = parse_program(
        "fn helper(x: i64) -> i64:\n    return x\n\
         fn caller(x: i64) -> i64:\n    return helper()\n",
    )
    .unwrap();
    let info = lumenc::types::analyze(&prog);
    let sigs = lumenc::mir::SigMap::from_program_with_info(&prog, &info);
    let caller = prog
        .iter()
        .find_map(|item| match item {
            lumenc::ast::Item::Fn(f) if f.name == "caller" => Some(f),
            _ => None,
        })
        .unwrap();
    assert!(!lumenc::mir::mir_eligible_with_sigs(caller, &info, &sigs));
}

#[test]
fn llvm_slots_do_not_collide_after_sanitizing() {
    let prog = compile(
        concat!(
            "fn f(x):\n",
            "    let _cse_0 = 99\n",
            "    return (x + 1) + (x + 1) + _cse_0\n",
        ),
        Path::new("."),
        true,
    )
    .unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    let body = ir
        .split_once("define i64 @lm_f")
        .and_then(|(_, rest)| rest.split_once("\n}\n"))
        .map(|(body, _)| body)
        .unwrap();
    let slots: Vec<&str> = body
        .lines()
        .filter_map(|line| line.trim().split_once(" = alloca "))
        .map(|(name, _)| name)
        .collect();
    let unique: std::collections::HashSet<&str> = slots.iter().copied().collect();
    assert!(!slots.is_empty());
    assert_eq!(
        slots.len(),
        unique.len(),
        "LLVM alloca names must be unique"
    );
}

#[test]
fn native_indirect_call_handles_four_arguments_safely() {
    let prog = parse_program(concat!(
        "fn f(a, b, c, d):\n",
        "    return a\n",
        "fn main():\n",
        "    let g = f\n",
        "    g(1, 2, 3, 4)\n",
    ))
    .unwrap();
    let asm = lumenc::codegen::Codegen::new().generate(&prog).unwrap();
    assert!(asm.contains("call lumen_call4"));
}

#[test]
fn backends_unwind_arena_at_try_catch_entry() {
    let prog = parse_program(concat!(
        "fn main():\n",
        "    try:\n",
        "        raise \"boom\"\n",
        "    catch err:\n",
        "        print(err)\n",
    ))
    .unwrap();
    let asm = lumenc::codegen::Codegen::new().generate(&prog).unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    assert!(asm.contains("call lumen_try_unwind_arena"));
    assert!(ir.contains("call void @lumen_try_unwind_arena()"));
}

#[test]
fn wave_c_nogc_defer_llvm() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join("lumen_wavec_nogc_defer");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("prog.lm");
    let exe_path = dir.join("prog.exe");
    std::fs::write(
        &src_path,
        "import mem\n@nogc\nfn nogc_defer_sum() -> int:\n    let p = mem.alloc(16)\n    defer mem.free(p)\n    unsafe:\n        mem.write_i64(p, 123)\n        return mem.read_i64(p)\nfn main():\n    print(nogc_defer_sum())\n",
    )
    .unwrap();
    let bld = std::process::Command::new(lumen)
        .args([
            "build",
            &src_path.to_string_lossy(),
            "-o",
            &exe_path.to_string_lossy(),
            "--backend",
            "llvm",
        ])
        .output()
        .unwrap();
    assert!(bld.status.success(), "{}", String::from_utf8_lossy(&bld.stderr));
    let out = std::process::Command::new(&exe_path).output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "123");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_d_parallel_for_all_backends() {
    let src = r#"
import mem

fn main():
    let n = 8
    let buf = mem.alloc(n * 8)
    parallel for i in 0..n:
        mem.write_i64(mem.ptr_add(buf, i * 8), (i + 1) * 10)
    let sum = 0
    for i in 0..n:
        sum = sum + mem.read_i64(mem.ptr_add(buf, i * 8))
    mem.free(buf)
    print(sum)
"#;
    let out = run_lumen_all_backends("wave_d_pfor", src);
    assert_eq!(out.trim(), "360");
}

#[test]
fn wave_d_gpu_shared_and_warp_ptx() {
    let src = r#"
import gpu
import math

@gpu
fn reduce_kernel(out_ptr: restrict *f32, x_ptr: restrict *f32, cnt_ptr: restrict *i32):
    let tid = gpu.thread_x()
    let lane = gpu.lane_id()
    let wsize = gpu.warp_size()
    let smem = gpu.shared_f32(64)
    let v = x_ptr[tid]
    let w = math.exp(v)
    smem[tid] = w
    gpu.sync_threads()
    let r = gpu.shfl_down_f32(-1, w, 16)
    let x = gpu.shfl_xor_f32(-1, r, 1)
    gpu.sync_warp(-1)
    if lane == 0 and wsize > 0:
        gpu.atomic_add_f32(out_ptr, x)
        gpu.atomic_add_i32(cnt_ptr, 1)
"#;
    let prog = compile(src, Path::new("."), true).expect("compile gpu kernel");
    assert!(lumenc::gpugen::has_gpu_kernels(&prog));
    let ir = lumenc::gpugen::generate_nvptx_ir(&prog).expect("generate nvptx ir");
    assert!(ir.contains("addrspace(3)"), "missing shared memory: {ir}");
    assert!(ir.contains("laneid"), "missing lane_id: {ir}");
    assert!(ir.contains("shfl.sync"), "missing warp shuffle: {ir}");
    assert!(ir.contains("atomicrmw fadd"), "missing float atomic add: {ir}");
    assert!(
        ir.contains("exp") || ir.contains("ex2.approx.f32"),
        "missing gpu math exp: {ir}"
    );
}

#[test]
fn wave_d_tensor_all_backends() {
    let src = r#"
import tensor

fn main():
    let a = tensor.from_list(2, 2, [1.0, 2.0, 3.0, 4.0])
    let b = tensor.from_list(2, 2, [5.0, 6.0, 7.0, 8.0])
    let c = tensor.matmul(a, b)
    let d = tensor.transpose(c)
    let e = tensor.relu(tensor.from_list(1, 3, [-2.0, 0.0, 3.0]))
    let p = tensor.softmax(tensor.from_list(1, 2, [1.0, 1.0]))
    let dp = tensor.dot(tensor.from_list(1, 3, [1.0, 2.0, 3.0]), tensor.from_list(1, 3, [4.0, 5.0, 6.0]))
    print(f"{tensor.rows(c)}x{tensor.cols(c)}:{int(tensor.get(c, 0, 0))},{int(tensor.get(d, 1, 0))},{int(tensor.argmax(c))}")
    print(f"{int(tensor.sum(e))}:{int(tensor.mean(p) * 100.0)}:{int(dp)}")
    tensor.free(a)
    tensor.free(b)
    tensor.free(c)
    tensor.free(d)
    tensor.free(e)
    tensor.free(p)
"#;
    let out = run_lumen_all_backends("wave_d_tensor", src);
    assert_eq!(out.trim(), "2x2:19,22,3\n3:50:32");
}

#[test]
fn wave_d_vm_conformance() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let src = r#"
import tensor
import mem

struct Boxed:
    v: i64

impl Boxed:
    fn add(self, d):
        self.v = self.v + d
        return self.v

fn fib(n):
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)

fn sum_tail(n, acc):
    if n == 0:
        return acc
    return sum_tail(n - 1, acc + n)

fn make_mul(k):
    return fn(x): x * k

fn inc(x):
    return x + 1

fn log_defer(out):
    defer:
        out.push("done")
    out.push("work")
    return 0

fn main():
    let b = Boxed(v: 10)
    let m3 = make_mul(3)
    let xs = []
    log_defer(xs)
    let caught = ""
    try:
        raise "err42"
    catch e:
        caught = e
    let t = tensor.from_list(1, 3, [2.0, 9.0, 4.0])
    let am = tensor.argmax(t)
    tensor.free(t)
    let buf = mem.alloc(32)
    parallel for i in 0..4:
        mem.write_i64(mem.ptr_add(buf, i * 8), i + 1)
    let psum = mem.read_i64(buf) + mem.read_i64(mem.ptr_add(buf, 8)) + mem.read_i64(mem.ptr_add(buf, 16)) + mem.read_i64(mem.ptr_add(buf, 24))
    mem.free(buf)
    print(f"{fib(10)}|{sum_tail(10000, 0)}|{b.add(5)}|{m3(4)}|{xs[0]},{xs[1]}|{caught}|{nil ?? 7}|{4 |> inc}|{am}|{psum}")
"#;
    let dir = temp_dir().join(format!("lumen_vm_conf_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("vm_conf.lm");
    std::fs::write(&file, src).unwrap();

    let interp_out = std::process::Command::new(lumen)
        .args(["run", &file.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        interp_out.status.success(),
        "interp failed: {}",
        String::from_utf8_lossy(&interp_out.stderr)
    );

    let vm_out = std::process::Command::new(lumen)
        .args(["run", "--vm", &file.to_string_lossy()])
        .env("LUMEN_VM_STRICT", "1")
        .output()
        .unwrap();
    assert!(
        vm_out.status.success(),
        "vm failed: {}",
        String::from_utf8_lossy(&vm_out.stderr)
    );

    assert_eq!(vm_out.stdout, interp_out.stdout);
    let txt = String::from_utf8_lossy(&vm_out.stdout);
    assert_eq!(txt.trim(), "55|50005000|15|12|work,done|err42|7|5|1|10");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unreachable_cycles_are_collected_on_every_engine() {
    // Self-referencing structs, a struct pair linked through a list, and a
    // map that holds itself: reference counting alone never frees these in
    // the interpreter or the VM (crate::cycles), and the native runtime
    // traces them. Reachable cycles must survive, and gc.live() must count
    // live objects.
    let dir = temp_dir().join(format!("lumen_gc_cycles_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("gc_cycles.lm");
    std::fs::write(&lm, r#"import gc

struct Node:
    val: int
    next: any
    items: list

fn make_garbage(n):
    for i in range(n):
        let a = Node(i, nil, [])
        let b = Node(i + 1, a, [a])
        a.next = b
        a.items.push(b)
        let m = {"self": nil}
        m["self"] = m

fn main():
    let keep = Node(7, nil, [1, 2])
    keep.next = keep
    let held = [keep]
    gc.collect()
    let base = gc.live()
    make_garbage(20000)
    gc.collect()
    let grown = gc.live() - base
    print("garbage freed:", grown < 100)
    print("kept:", keep.next.next.val, len(held), keep.items)
    gc.pause()
    make_garbage(10)
    gc.resume()
    gc.collect()
    print("after pause:", gc.live() - base < 100)
    let live_nodes = []
    for i in range(1000):
        live_nodes.push(Node(i, nil, []))
    print("live counted:", gc.live() - base >= 1000)
"#).unwrap();
    let output = run_all_backends(&dir, &lm, "gc_cycles", true);
    assert_eq!(
        output.trim(),
        "garbage freed: true\nkept: 7 1 [1, 2]\nafter pause: true\nlive counted: true"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn native_null_deref_reports_and_exits_1() {
    // LLVM deleted a provably null typed load as UB and exited 0; the ASM
    // build faulted with no message and lost buffered stdout (SYS-12).
    assert_native_fault_reported(
        NATIVE_BACKENDS,
        "null",
        "import mem\nfn main():\n    let p: *i64 = mem.null()\n    print(\"before\")\n    print(p[0])\n",
        "runtime error[E0006]: null pointer dereference\n",
        "fault.lm:5:5\n",
    );
}

#[test]
fn native_invalid_memory_write_reports_and_exits_1() {
    // A write far outside an allocation ended with a bare access violation.
    assert_native_fault_reported(
        NATIVE_BACKENDS,
        "oob",
        "import mem\nfn main():\n    let p: *i64 = mem.alloc(16)\n    print(\"before\")\n    p[100000000000] = 1\n    print(\"after\")\n",
        "runtime error[E0006]: invalid memory access (segmentation fault)\n",
        "fault.lm:5:5\n",
    );
}

#[cfg(windows)]
#[test]
fn asm_null_deref_inside_try_ends_the_program() {
    // ASM code has no null check, so the access faults and `try` cannot
    // catch it. tests/regressions/null_pointer_caught.lm covers the engines
    // that can.
    assert_native_fault_reported(
        &["asm"],
        "null_try",
        "import mem\nfn main():\n    let p: *i64 = mem.null()\n    print(\"before\")\n    try:\n        print(p[0])\n    catch e:\n        print(\"caught\")\n",
        "runtime error[E0006]: null pointer dereference\n",
        "fault.lm:6:9\n",
    );
}

#[cfg(windows)]
#[test]
fn asm_stack_overflow_reports_recursion() {
    // LLVM may turn the recursion into a loop, so only ASM is checked.
    assert_native_fault_reported(
        &["asm"],
        "overflow",
        "fn down(n: int) -> int:\n    if n == 0:\n        return 0\n    return down(n + 1) + 1\nfn main():\n    print(\"before\")\n    print(down(1))\n",
        "= help: recursion too deep; check the recursive call's base case, or use a loop\n",
        "runtime error[E0006]: stack overflow\n  --> ",
    );
}

#[test]
fn float_spelling_and_utf8_title_match_on_every_engine() {
    // Found by differential fuzzing. Native printing kept 17 significant
    // digits where Rust rounds a tie up (1e15 + 0.3 printed ...0.2, Rust ...0.3), and cut
    // floats wider than 64 bytes (1e300, subnormals). The interpreter's
    // title() pushed each UTF-8 byte as its own character.
    let dir = temp_dir().join(format!("lumen_float_fmt_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("ff.lm");
    std::fs::write(&lm, r#"fn main():
    print(1e15 + 0.3, 1e15 + 0.75, -(1e15 + 0.25), 0.1 + 0.2, 1.0 / 3.0)
    print(1e-7, 2.5e-3, 123456789.125, 1e21)
    let big = -1.5e300 * 10.0
    let tiny = 3.0 * 1e-320
    print(len(str(big)), str(big)[0:6], len(str(tiny)), str(tiny)[-3:])
    print(f"{big}" == str(big), f"{tiny}" == str(tiny))
    print("é,ü ab".title(), "àb cD".title())
"#).unwrap();
    let out = run_all_backends(&dir, &lm, "ff", true);
    assert_eq!(
        out.trim(),
        "1000000000000000.3 1000000000000000.8 -1000000000000000.3 0.30000000000000004 0.3333333333333333\n\
         0.0000001 0.0025 123456789.125 1000000000000000000000.0\n\
         305 -15000 322 003\n\
         true true\n\
         é,ü Ab àb Cd"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_f_flash_attention_rope_builds_and_verifies() {
    // The @gpu kernels compile to PTX, which needs a clang built with the
    // NVPTX target. The installer's LLVM ships without it, so this proof
    // runs only where such a clang exists.
    if lumenc::llvm::find_clang_for_target("nvptx64").is_none() {
        eprintln!("SKIP wave_f_flash_attention_rope: no clang with the nvptx64 target");
        return;
    }
    let dir = temp_dir().join(format!("lumen_wf_fa_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let lm = root.join("examples/flash_attention_rope.lm");
    let exe = dir.join("flash_attention_rope.exe");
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
        "flash_attention_rope build failed: {}",
        String::from_utf8_lossy(&b.stderr)
    );
    let r = std::process::Command::new(&exe).output().unwrap();
    assert!(r.status.success());
    assert_eq!(
        String::from_utf8_lossy(&r.stdout).trim(),
        "flash_attn_rope ok=true o0=true"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_h_thread_gc_safety() {
    let dir = temp_dir().join(format!("lumen_wh_thread_gc_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("thread_gc.lm");
    let exe = dir.join("thread_gc.exe");
    let src = r#"
import thread
import sync
import gc

struct Msg:
    tag: str
    items: list

fn worker(ch_id: i64, k: i64):
    let acc = []
    for i in 0..40:
        acc.push(f"item-{k}-{i}")
    gc.collect()
    let sent = Msg(tag: f"chan-{k}", items: [k, k + 1, acc[39]])
    sync.channel_send(ch_id, sent)
    return Msg(tag: f"ret-{k}", items: [acc[0], acc[39], f"sum-{k * 10}"])

fn main():
    let ch = sync.channel_new(8)
    let ts = []
    for k in 0..4:
        ts.push(thread.spawn(fn(arg) = worker(ch, arg), k))
    let rets = []
    for t in ts:
        rets.push(thread.join(t))
    gc.collect()
    let chan_tags = []
    for _ in 0..4:
        let m = sync.channel_recv(ch)
        chan_tags.push(m.tag)
    sync.channel_free(ch)
    gc.collect()
    chan_tags.sort()
    let ret_tags = [r.tag for r in rets]
    let last_items = [r.items[2] for r in rets]
    print(f"{chan_tags.join(\",\")}|{ret_tags.join(\",\")}|{last_items.join(\",\")}")
"#;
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
    let r = std::process::Command::new(&exe)
        .env("LUMEN_GC_STRESS", "1")
        .output()
        .unwrap();
    assert!(
        r.status.success(),
        "thread gc run failed: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&r.stdout).trim(),
        "chan-0,chan-1,chan-2,chan-3|ret-0,ret-1,ret-2,ret-3|sum-0,sum-10,sum-20,sum-30"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_h_gpu_short_circuit_ptx() {
    let src = r#"
@gpu
fn safe_mark(arr: *f32, n: i32):
    let i = gpu.thread_x() as i32
    if i >= 0 and i < n and arr[i] > 0.0:
        arr[i] = 1.0
    if i < 0 or i >= n:
        return
"#;
    let prog = compile(src, Path::new("."), false).unwrap();
    let ir = lumenc::gpugen::generate_nvptx_ir(&prog).unwrap();
    assert!(
        ir.contains("g.sc.rhs") && ir.contains("g.sc.short") && ir.contains("g.sc.end"),
        "expected short-circuiting blocks in @gpu IR, got:\n{ir}"
    );
}

#[test]
fn wave_h_asm_multi_arg_and_cast() {
    let src = r#"
import cffi
import simd

fn main():
    let a = cffi.cbuf(16)
    let b = cffi.cbuf(16)
    let c = cffi.cbuf(16)
    cffi.set_f32(a, 0, 1.0)
    cffi.set_f32(a, 4, 2.0)
    cffi.set_f32(a, 8, 3.0)
    cffi.set_f32(a, 12, 4.0)
    cffi.set_f32(b, 0, 5.0)
    cffi.set_f32(b, 4, 6.0)
    cffi.set_f32(b, 8, 7.0)
    cffi.set_f32(b, 12, 8.0)
    simd.gemm_f32(2, 2, 2, cffi.addr(a), cffi.addr(b), cffi.addr(c))
    let c0 = cffi.get_f32(c, 0)
    let c3 = cffi.get_f32(c, 12)
    let cast_str = f"{3.9 as i32}|{260 as u8}|{255 as i8}|{42 as f64}|{(42 != 0) as bool}|{(0 != 0) as bool}|{1.25 as f32}"
    print(f"{c0},{c3}|{cast_str}")
"#;
    let native_out = run_lumen_all_backends("wave_h_asm_cast", src);
    let vm_out = run_lumen_vm("asm_cast", src);
    assert_eq!(native_out, "19.0,50.0|3|4|-1|42.0|true|false|1.25");
    assert_eq!(vm_out, "19.0,50.0|3|4|-1|42.0|true|false|1.25");
}

#[test]
fn core_language_matches_debug_and_optimized_native() {
    let dir = temp_dir().join(format!("lumen_debug_optimized_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("core.lm");
    std::fs::write(
        &lm,
        r#"fn fib(n):
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)
fn make(base):
    return fn(delta) = base + delta
fn main():
    let xs = [3, 1, 2]
    xs.sort()
    let total = 0
    for value in xs:
        total = total + value
    let m = {"a": 1, "b": 2}
    let f = make(5)
    print(fib(12), total, f(4), 1.25 * 2.0, m["a"] + m["b"])
    try:
        raise "boom"
    catch e:
        print(e)
    print(xs)
"#,
    )
    .unwrap();
    let output = run_all_backends(&dir, &lm, "core", true);
    assert_eq!(
        output.trim(),
        "144 6 9 2.5 3
boom
[1, 2, 3]"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A fault inside a loop body names its own line on every engine. The
/// optimizer once hoisted loop bodies' line markers out of the loop, so
/// every fault in a loop reported the loop's first line.
#[test]
fn loop_faults_report_their_own_line() {
    let dir = temp_dir().join(format!("lumen_loopline_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("main.lm"),
        "fn main():\n    let xs = [1, 2, 3]\n    for i in 0..5:\n        let a = i * 2\n        print(xs[i])\n",
    )
    .unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    for args in [vec!["run", "main.lm"], vec!["run", "--interp", "main.lm"]] {
        let out = std::process::Command::new(lumen).args(&args).current_dir(&dir).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("5 |         print(xs[i])"), "{args:?}: {err}");
    }
    let exe = dir.join(if cfg!(windows) { "m.exe" } else { "m" });
    let bld = std::process::Command::new(lumen)
        .args(["build", "main.lm", "-o"])
        .arg(&exe)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(bld.status.success(), "{}", String::from_utf8_lossy(&bld.stderr));
    let out = std::process::Command::new(&exe).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("--> main.lm:5:9"), "llvm: {err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Windows grows the stack one page at a time. The ASM backend moved rsp past
/// the guard pages in one step, so a function with a large frame ended the
/// program without a message.
#[test]
fn functions_with_large_frames_touch_every_stack_page() {
    let mut src = String::from("fn large(depth):\n    let n = 0\n");
    for i in 0..3000 {
        src.push_str(&format!("    n += f\"[{{depth}}:{{{i}:>5}}]\".len()\n"));
    }
    let endless = format!("{src}    return large(depth + 1) + n\nprint(\"before\")\nlarge(0)\n");
    src.push_str("    if depth > 0:\n        n += large(depth - 1)\n    return n\nprint(large(3))\n");
    assert_eq!(run_lumen_all_backends("large_frames", &src).trim(), "108000");
    if cfg!(windows) {
        assert_native_fault_reported(&["asm"], "endless_frames", &endless, "stack overflow", "");
    }
}
