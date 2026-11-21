# Current Boundaries and Design Trade-Offs

Lumen is designed around a compact core with predictable semantics across its interpreter and native backends. Here are the intentional boundaries to keep in mind.

## 1. Boxed Integers Are 48-Bit Signed (`i48`)
Because dynamic values use 64-bit NaN-boxing, dynamic `int` values carry a 48-bit signed two's-complement payload (`[-140,737,488,355,328, +140,737,488,355,327]`, roughly `±1.4×10¹⁴`) and wrap deterministically on overflow across all backends.
- Need full 64-bit raw integers in memory or FFI structs? Use `repr(C)` fields (`i64`, `u64`) or `mem.read_i64` / `mem.write_i64` / `cffi.set_i64`.

## 2. Raw Pointers and Hardware Access Require `unsafe`
Dereferencing raw pointers (`*p`, `p[i]`, `p.field`), calling raw pointer exports, and invoking freestanding hardware intrinsics (`io.*`, `cpu.*`) require an `unsafe:` block or `unsafe fn`. Inside `unsafe:`, memory safety and pointer validity are the programmer's responsibility.

## 3. FFI Callbacks Require a Native Build
`cffi.callback(fn)` produces a native C function pointer for OS APIs (such as a Win32 `WndProc`). Because the tree-walking interpreter (`lumen run`) does not JIT-compile functions to machine addresses, programs that register OS callbacks must be compiled with `lumen build`. Standard `extern "C"` / `extern "system"` calls work in all three modes (`lumen run`, `lumen build`, and `lumen build --backend asm`).

## 4. Freestanding Targets Omit the Managed Runtime
`--kind freestanding` (`--target i686-unknown-none` for Multiboot x86 ELF kernels and `--target x86_64-pc-windows-msvc` for Windows `.sys` kernel drivers) compiles without the C runtime, libc, or garbage collector.
- In freestanding mode, use unboxed integers, `const`, bitwise ops, `repr(C)` / `repr(C, packed)` structs, `volatile` MMIO fields, `[T; N]` fixed arrays, `*T` raw pointers, `io.*`, and `cpu.*`.
- Managed heap types (GC strings, dynamic lists, maps, closures, and `try`/`catch`) are hosted-mode features and are rejected at compile time in `--kind freestanding`.

## 5. Single-Threaded Managed Runtime
The hosted GC runtime scans a single thread's stack and root set. Multi-process concurrency works normally; shared-memory multithreading inside the managed GC heap is not exposed.
