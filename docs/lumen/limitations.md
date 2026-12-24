# Execution limits and portability

## Hosted integers and raw memory

A hosted Lumen integer carries a full signed 64-bit integer value (`-9223372036854775808` to `9223372036854775807`): values inside the 48-bit inline NaN-box range (`-140737488355328` to `140737488355327`) stay unallocated immediates and larger values promote transparently via `OBJ_INT64`. A `repr(C)` struct or byte buffer can also store eight-byte C integers directly. [Numeric values](../syntax/values.md)

Some casts differ between `lumen run` and a compiled program. `lumen run` keeps the whole number of `300.7 as u8` (300) and the precision of `2.9 as f32`, and leaves `true as i64`, `nil as i64` and text unchanged. A compiled program cuts, rounds and converts them (44, 2.9000000953674316, 1, 0, an address), and reports an error for a bool, `nil` or text as `f64` and for a float outside 64 bits as an integer. Use `int(v)` and `float(v)`, or mask with `&`, where the value can be one of these. Which rule becomes the common one is open in decision 0030.

A raw pointer refers to memory owned by the caller, the OS, or an explicit allocator. Its declared type controls layout and access width. Mark raw operations with `unsafe:` to make these assumptions visible. A hosted C export that accepts or returns raw pointers requires `unsafe fn`. The caller supplies a valid allocation and keeps it alive while the pointer is used. [Systems and memory](../syntax/systems-and-memory.md)

## Module visibility and namespaces

Modules using contextual `pub` (`pub fn`, `pub struct`, `pub const`, `pub static`) are scoped to their module prefix so independent packages cannot collide, and private symbols cannot be called from outside. Legacy modules with no `pub` declarations keep all top-level items visible for backward compatibility. See [Imports and modules](../syntax/imports.md).

## Variables and map keys across engines

Use `let` to declare new names. A bare assignment to an undeclared name creates a global in the interpreter and a slot in the current function in native builds. This affects which functions can see the name. [Variables](../syntax/variables.md)

Integers, whole-valued float aliases, strings, booleans and `nil` compare by value and make portable map keys. Lists and maps compare by their contents with `==`, but as map keys they count by identity in every engine, so two separately built lists with the same items are different keys. Functions, byte buffers and structs without an `__eq__` method are equal only to themselves. Use a scalar ID when two equal collections need to find the same entry. [Maps](../syntax/maps.md)

## Functions and native calls

Named functions, anonymous functions and captured variables work in the hosted engines. Indirect calls through a function value and closures with captured variables work in the interpreter and both native backends; a nine-argument call through a function value and a six-argument closure with five captures give the same results in all three.

Typed `extern "C"` scalar/pointer calls and `cffi.*` dynamic loading are implemented for the tree-walker and bytecode VM on x86-64 Linux and Windows. So are callbacks. Callback signatures allow up to eight integer, boolean, or pointer arguments in any mix and integer, boolean, pointer, or void results. Each arity and return class allows 64 registrations over the process lifetime. Floating-point callback signatures and worker-thread dispatch remain unsupported. [Calling C libraries](ffi.md)

A Lumen error or panic inside an interpreted callback is caught at the callback boundary instead of unwinding through C frames. The callback returns zero and `cffi.callback_error()` consumes the first pending message. Foreign-thread calls are rejected and counted in `cffi.callback_stats`. Floating-point callback signatures and worker-thread dispatch are unsupported. Native registrations must be disconnected before freeing the Lumen callback. [Calling C libraries](ffi.md)

## Interpreted FFI limits

Typed FFI calls do not validate the declaration against the library's actual signature. A mismatch can corrupt memory or crash the process. Disconnect native registrations before calling `cffi.callback_free`. Interpreted engines reject by-value structs and variadic declarations; use pointer-based repr(C) output buffers and fixed declarations. `call_raw` accepts a typed list of integer/pointer words and rejects Lumen float values; it still cannot validate the native function's actual signature.

## Calls from top-level code

Calls made at file scope behave as they do inside `fn main():` in the interpreter and both native backends, including destructuring a returned list and matching an enum value. [Destructuring example](../syntax/variables.md#destructuring) · [Enum example](../syntax/structs.md)

## Managed memory and concurrency

The native runtime supports multi-threaded OS threads (`thread.spawn` / `join` with closures or raw `@nogc` functions), persistent fork-join (`parallel.for_range`), and synchronization primitives (`sync.mutex_*`, `spinlock_*`, `barrier_*`, `channel_*`), using thread-local (`LUMEN_TLS`) GC/arena/exception state with global table locks and `atomic.*` operations. The collector does not free shared objects while a thread stays inside a C function; the interpreter and VM values are single-threaded, so `lumen run` executes a program that imports `thread` and calls `spawn` as a temporary native LLVM build (it needs the native toolchain; `LUMEN_RUN_NATIVE=0` keeps it in-process, where `thread.spawn` reports an error). [Memory management](memory.md) · [Systems and memory](../syntax/systems-and-memory.md)

One tensor can be as large as the memory of the machine, on every engine. A larger one raises an error, and so does one that gets no memory. On Linux the system may end a program that uses more memory than is free, although each of its tensors fits. In a container the limit is still the memory of the whole machine. [Tensors](../syntax/library.md#tensor)

## Target-specific behavior

Hosted LLVM native builds support Windows x86-64 (`x86_64-pc-windows-gnu`), Linux (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`), macOS (`x86_64-apple-darwin`, `aarch64-apple-darwin`), and WebAssembly (`wasm32-unknown-emscripten`), plus optional embedded NVIDIA PTX via `--gpu-arch` when `nvcuda.dll` / `libcuda.so` is present at runtime. The portable interpreter and bytecode VM can run core language programs on all desktop hosts. Windows-specific APIs (e.g. COM/`win32` bindings) depend on Windows, while POSIX sockets, pthreads, and `dlopen` work natively on Linux/macOS. Freestanding targets (`i686-unknown-none`, `x86_64-unknown-none`, `aarch64-unknown-none`, `riscv64-unknown-none`, `x86_64-pc-windows-msvc`, `x86_64-unknown-uefi`) use their own unboxed LLVM lowering, entry points, and hardware intrinsics. [The interpreter and native backends](two-backends.md) · [Freestanding targets](drivers-and-kernels.md)
