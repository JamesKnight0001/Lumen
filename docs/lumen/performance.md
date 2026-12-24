# How native Lumen runs

The interpreter walks a Rust syntax tree. A hosted native build links generated machine code with the C runtime. When comparing results, record the backend, compiler options, input and measurement method. Timing the executable from process start includes different work from timing a loop inside the program.

## Numeric code

Dynamic native values occupy one 64-bit word. The compiler can keep proven integer and float locals unboxed in registers or stack slots. LLVM can emit internal `fastcc i64` workers for eligible integer functions. Arithmetic in those workers raises an error on overflow like everywhere else, and direct tail calls can reuse a frame. Recursive functions with two non-tail-recursive branches still perform recursive work. A value counts as a proven integer when it comes from an integer literal, integer arithmetic, a function proven to return integers, or the builtin `int(x)`, which returns an integer or raises. So `fib(int(os.getenv("N")))` gets the unboxed worker. A program that defines its own `int` loses that proof.

Struct fields can stay on the float path as well. A field qualifies when every struct that declares it types it `f64`, and every write to it stores a proven float: each constructor argument (positional or named) and each `x.field = value`, wherever it appears in the program. Both native backends then do arithmetic on the field's value directly instead of dispatching on a boxed value. The same holds for `float(x)` and for the `math` functions that always return a float, such as `sqrt`, `abs`, `floor`, `min`, `max`, `pow` and `sin`. `math.sqrt`, `math.min` and `math.max` compile to single instructions. One write that is not provably a float turns the fast path off for that field everywhere. Examples are an integer argument such as `Body(1, 2.0)`, a named constructor call that leaves the field out, or an assignment from an untyped method parameter. Results do not change either way. On Windows x86-64, the n-body phase of `plan/workbench/investigations/performance/bench/b_nbody_phases.lm` (five `Body` structs, 200,000 steps) went from 405 ms to 184 ms with LLVM and from 506 ms to 198 ms with assembly. These are medians of three runs, timed inside the program.

On known numeric lists, LLVM can inline indexed reads and length loads. Loops proven to avoid managed allocation can omit GC polling. Generated LLVM IR for a program is available beside the output from `lumen build file.lm --backend llvm -o app.exe`. [Native backends](two-backends.md)

## C-layout access and temporary allocations

LLVM lowers typed pointer arithmetic and C-struct field access to address calculations and native loads or stores. A `repr(C)` array of particle records, for example, can be updated in place without constructing managed structs for each record.

Escape analysis lets the compiler place eligible lists, maps, structs and comprehensions in a per-call arena. The runtime releases that storage when the call returns. Returning a collection or storing it in another object normally requires storage with a longer lifetime. [Memory management](memory.md)

## Insertion-ordered hash maps

The native runtime stores key/value pairs in 16-byte slots in insertion order. A separate linear-probing hash index points to those slots. Deleting a key repairs the affected probe cluster and releases its slot. When at least half the slots are vacant, the runtime compacts the surviving entries in order.

The interpreter uses Rust's hash index and the same compaction rule. When the first keys are consecutive integers starting at zero, it can read or overwrite them directly in their insertion slots. It tracks the length of that initial sequence and shortens it on deletion. Other keys use the regular lookup path.

On Windows x86-64, deleting 8,000 integer keys from a populated map took **0.138 ms** with LLVM and **0.121 ms** with assembly, down from 608.55 ms and 133.16 ms respectively. These are medians of seven runs per revision, timed inside the program. The LLVM process's median peak working set fell from 1,005.60 MiB to 4.68 MiB because deletion stopped allocating replacement hash tables in the function's arena.

The historical build-and-lookup benchmark below measures a different workload. It performs one million updates across 100,000 distinct integer keys, followed by 100,000 lookups.

## Historical benchmark results

The following are recorded Windows x86-64 best-of-five wall-clock results. The recorded tool versions were LLVM/Clang 21.1.6, GCC 16.1, Rust 1.96, OpenJDK 25, Node 24 and CPython 3.14. The particle workload ran 200 frames over 100,000 C-layout records. It took 46.50 ms in Lumen, 45.77 ms with GCC `-O2` and 47.21 ms with Clang `-O2`.

| Workload | Lumen LLVM | C `-O2` | Rust `-O` | Java | Node | Python |
|---|---:|---:|---:|---:|---:|---:|
| `fib(35)` recursion | 35 ms | 21 ms | 29 ms | 96 ms | 178 ms | 1,244 ms |
| Float reduction, 50 million iterations | 54 ms | 53 ms | 53 ms | 184 ms | 110 ms | 4,684 ms |
| Integer loop and modulo, 50 million iterations | 56 ms | 54 ms | 57 ms | 133 ms | 164 ms | 4,900 ms |
| Map build and lookup | 19 ms | 12 ms | 28 ms | 115 ms | 109 ms | 170 ms |

For a runnable measurement in the repository, the native Dodge client accepts `--profile`. It times replay simulation and Direct2D rendering separately and reports tick and frame totals, so the two operations can be compared across builds. [Build and profile Dodge](../../examples/dodge/README.md)

## `@nogc`, AVX2+FMA vectorization, multithreading, and `@gpu` PTX

The native LLVM CLI also accepts `--native` (enables host ISA such as `-march=native` / AVX2+FMA), `--cpu <arch>`, `--fast-math`, and `--gpu-arch <sm_XX>` (default `sm_75`):

- `@nogc` functions bypass dynamic boxing and `wrap48`, enabling full 64-bit integer/pointer ops and LLVM loop vectorization (`restrict *T` + `--native`).
- `parallel.for_range` and multi-core `simd.gemm_f32` dispatch across a persistent host worker pool (`parallel.num_threads()`).
- `@gpu` kernels compile directly via LLVM NVPTX64 to PTX embedded in the executable and execute on NVIDIA GPUs through `nvcuda.dll`. See `plan/benchmarks/systems_compute_upgrade.md` for measured multi-core AVX2+FMA and >1 Trillion FP32 FLOP GPU benchmarks.
