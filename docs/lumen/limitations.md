# Execution limits and portability

## Hosted integers and raw memory

A hosted Lumen integer carries a full signed 64-bit integer value (`-9223372036854775808` to `9223372036854775807`): values inside the 48-bit inline NaN-box range (`-140737488355328` to `140737488355327`) stay unallocated immediates and larger values promote transparently via `OBJ_INT64`. A `repr(C)` struct or byte buffer can also store eight-byte C integers directly. [Numeric values](../syntax/values.md)

A raw pointer refers to memory owned by the caller, the OS, or an explicit allocator. Its declared type controls layout and access width. Mark raw operations with `unsafe:` to make these assumptions visible. A hosted C export that accepts or returns raw pointers requires `unsafe fn`. The caller supplies a valid allocation and keeps it alive while the pointer is used. [Systems and memory](../syntax/systems-and-memory.md)

## Module visibility and namespaces

Modules using contextual `pub` (`pub fn`, `pub struct`, `pub const`, `pub static`) are scoped to their module prefix so independent packages cannot collide, and private symbols cannot be called from outside. Legacy modules with no `pub` declarations keep all top-level items visible for backward compatibility. See [Imports and modules](../syntax/imports.md).

## Variables and map keys across engines

Use `let` to declare new names. A bare assignment to an undeclared name creates a global in the interpreter and a slot in the current function in native builds. This affects which functions can see the name. [Variables](../syntax/variables.md)

Integers, whole-valued float aliases, strings, booleans and `nil` make portable map keys. A list used as a key has an observable difference. Looking up the same list object again matches by identity in native code and misses in the interpreter. Use a scalar ID when a collection needs to be identified across engines. [Maps](../syntax/maps.md)

## Functions and native calls

Named functions, anonymous functions and captured variables work in the hosted engines. Native indirect calls through a function value accept up to four explicit arguments. The native closure-call runtime also limits the sum of explicit arguments and captures to eight. Direct calls to named Lumen functions use a different path.

Native FFI calls (`extern "C"`) and `cffi.*` dynamic calls/callbacks work across both Windows (`x86_64`) and GNU/Linux (`x86_64` SysV AMD64 and `aarch64` AAPCS64). In the interpreter, direct `extern "C"` calls also run natively via platform trampolines, while programs needing native exports or static binaries use `lumen build --backend llvm`. The native callback pool has 256 slots (reclaimable via `cffi.callback_free`), and a callback accepts up to eight integer or pointer arguments. [Calling C libraries](ffi.md)

A Lumen error raised inside a native callback is caught at the callback boundary instead of unwinding through C frames. The callback returns 0, and `cffi.callback_error()` returns the first pending message (or `nil`) and clears it. [Calling C libraries](ffi.md)

## Calls from top-level code

Two examples in the syntax reference depend on where a call is made. Both work in the interpreter and both native backends when called from `fn main():`.

- The destructuring example calls `endpoints(xs)` to read the first and last entries of a list. Moving `let first, last = endpoints([3, 7, 9])` to file scope raises `cannot index this value` in native builds. Declaring the parameter as `xs: list` also makes that top-level call work. [Destructuring example](../syntax/variables.md#destructuring)
- The enum example calls `warmth(c)` to match `Color.Blue`. With the binding and call at file scope, the interpreter returns `"cool"` and both native builds return `nil`. [Enum example](../syntax/structs.md)

## Managed memory and concurrency

The native runtime supports multi-threaded OS threads (`thread.spawn` / `join` with closures or raw `@nogc` functions), persistent fork-join (`parallel.for_range`), and synchronization primitives (`sync.mutex_*`, `spinlock_*`, `barrier_*`, `channel_*`), using thread-local (`LUMEN_TLS`) GC/arena/exception state with global table locks and `atomic.*` operations. Note that threads spawned directly from external C code (not via `thread.spawn`) should avoid calling into GC-allocating Lumen code without calling thread init; the Rust interpreter supports OS-thread execution of native sync/atomics only in compiled native builds. [Memory management](memory.md) · [Systems and memory](../syntax/systems-and-memory.md)

## Target-specific behavior

Hosted LLVM native builds support Windows x86-64 (`x86_64-pc-windows-gnu`), Linux (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`), macOS (`x86_64-apple-darwin`, `aarch64-apple-darwin`), and WebAssembly (`wasm32-unknown-emscripten`), plus optional embedded NVIDIA PTX via `--gpu-arch` when `nvcuda.dll` / `libcuda.so` is present at runtime. The portable interpreter and bytecode VM can run core language programs on all desktop hosts. Windows-specific APIs (e.g. COM/`win32` bindings) depend on Windows, while POSIX sockets, pthreads, and `dlopen` work natively on Linux/macOS. Freestanding targets (`i686-unknown-none`, `x86_64-unknown-none`, `aarch64-unknown-none`, `riscv64-unknown-none`, `x86_64-pc-windows-msvc`, `x86_64-unknown-uefi`) use their own unboxed LLVM lowering, entry points, and hardware intrinsics. [The interpreter and native backends](two-backends.md) · [Freestanding targets](drivers-and-kernels.md)
