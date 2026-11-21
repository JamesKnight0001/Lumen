# How It Runs Fast

Lumen looks like a high-level scripting language, but `lumen build` compiles to native machine code that matches `gcc -O2` and `clang -O2` on numeric loops and `repr(C)` game/physics workloads, and beats Rust's `std::collections::HashMap` on 10⁶-entry integer hash-map benchmarks.

## 1. NaN-Boxed 64-Bit Values
Every dynamic value fits in a single 64-bit word. Integers (48-bit signed two's-complement payload), IEEE-754 doubles, booleans, and `nil` live inline with zero heap allocation.

## 2. Unboxed Numeric & `fastcc i48` Tail-Recursive Fast Paths
Whole-program type analysis (`types::analyze`) proves which locals, parameters, list elements, and functions are purely integer or float:
- **Raw `i64` & `double` stack slots (`raw_slots`, `raw_fslots`)**: Proven-int and proven-float locals stay unboxed in SSA `alloca i64` / `alloca double` slots across loops, eliminating per-iteration NaN-box/unbox traffic.
- **`internal fastcc i48 @lmraw_*` worker functions**: Pure-integer recursive functions emit an unboxed 48-bit `i48` fastcc worker (`eval_i48`). Because `add i48`, `sub i48`, and `mul i48` preserve exact 48-bit wrapping semantics without post-call sign-extension instructions, LLVM's `TailRecursionElimination` pass transforms recursive accumulators (including `fib(35)`) into tight register loops (`35 ms`, down from `57 ms`).
- **Inline list reads & `.len()`**: Int-only and float-only lists read `xs[i]` and `xs.len()` directly from the `LumenList` header in LLVM IR without calling `lumen_index_get`.
- **Infallible loop GC safepoint elision**: Loops whose bodies only perform unboxed math, raw pointer/struct operations, or infallible helpers (`stmts_infallible`) omit per-iteration `lumen_gc_safepoint()` calls and `err_jmp` branches.

## 3. Zero-Call `repr(C)` & `*T` Pointer Lowering
In the LLVM backend, typed pointer indexing and `repr(C)` / `repr(C, packed)` struct field accesses (`p[i].x`, `p.field`, `*p = v`) lower directly to `inttoptr` + `getelementptr inbounds nuw i8` + native `load` / `store` (`float`, `double`, `i8..i64`) with **zero runtime helper calls**.
- On a 100,000-particle `repr(C)` `Particle { x: f32, y: f32, vx: f32, vy: f32 }` simulation over 200 frames (`2×10⁷` struct updates, `plan/tests/bench_particles.lm`), `@lm_step` contains zero `@lumen_` calls and runs in **`46.50 ms`** - matching `gcc -O2` (`45.77 ms`) and `clang -O2` (`47.21 ms`).

## 4. Flat 16-Byte Open-Addressed Hash Maps (`LumenMapEntry`)
The runtime hash map uses a flat 16-byte `LumenMapEntry { uint64_t key; Val val; }` open-addressed table with SplitMix64 integer hashing, backward-shift deletion (no tombstones), and a fast path that skips insertion-order tracking until `.keys()` / `.values()` / `.items()` is requested.
- Building and probing 1,000,000 integer keys (`bench/map.lm`) completes in **`19 ms`** (vs **`28 ms`** in Rust `std::collections::HashMap` and **`12 ms`** in hand-rolled C).

## 5. Escape Analysis & Per-Call Arena Allocation
Lists, maps, structs, and list comprehensions that provably do not escape their defining function are bump-allocated in a per-call arena and freed in bulk on return, bypassing the GC heap completely.

## Benchmark Summary (`python bench/bench.py` & `bench_particles.lm`)

Measured on Windows x86-64 (LLVM/clang 21.1.6, MinGW GCC 16.1, rustc 1.96, OpenJDK 25, Node 24, CPython 3.14), best-of-5 wall-clock:

| Workload | Lumen (`llvm`) | C `-O2` | Rust `-O` | Java | Node | Python |
|---|---:|---:|---:|---:|---:|---:|
| `fib(35)` recursion | **35 ms** | 21 ms | 29 ms | 96 ms | 178 ms | 1244 ms |
| float reduce, 5×10⁷ | **54 ms** | 53 ms | 53 ms | 184 ms | 110 ms | 4684 ms |
| int loop + modulo, 5×10⁷ | **56 ms** | 54 ms | 57 ms | 133 ms | 164 ms | 4900 ms |
| hash-map build+lookup, 10⁶ | **19 ms** | 12 ms | 28 ms | 115 ms | 109 ms | 170 ms |
| 100k `repr(C)` `f32` particles × 200 frames | **46.5 ms** | 45.8 ms | - | - | - | - |
