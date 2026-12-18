# Execution limits and portability

## Hosted integers and raw memory

A hosted Lumen integer carries a signed 48-bit payload. Integer arithmetic wraps between `-140737488355328` and `140737488355327`. An `i64` declaration on a hosted function or C export still uses this range when a value enters Lumen. A `repr(C)` struct or byte buffer can have an eight-byte C integer field. The storage layout and the range of a boxed Lumen value are separate properties. [Numeric values](../syntax/values.md)

A raw pointer refers to memory owned by the caller, the OS, or an explicit allocator. Its declared type controls layout and access width. Mark raw operations with `unsafe:` to make these assumptions visible. A hosted C export that accepts or returns raw pointers requires `unsafe fn`. The caller supplies a valid allocation and keeps it alive while the pointer is used. [Systems and memory](../syntax/systems-and-memory.md)

## Module visibility and namespaces

Modules using contextual `pub` (`pub fn`, `pub struct`, `pub const`, `pub static`) are scoped to their module prefix so independent packages cannot collide, and private symbols cannot be called from outside. Legacy modules with no `pub` declarations keep all top-level items visible for backward compatibility. See [Imports and modules](../syntax/imports.md).

## Variables and map keys across engines

Use `let` to declare new names. A bare assignment to an undeclared name creates a global in the interpreter and a slot in the current function in native builds. This affects which functions can see the name. [Variables](../syntax/variables.md)

Integers, whole-valued float aliases, strings, booleans and `nil` make portable map keys. A list used as a key has an observable difference. Looking up the same list object again matches by identity in native code and misses in the interpreter. Use a scalar ID when a collection needs to be identified across engines. [Maps](../syntax/maps.md)

## Functions and native calls

Named functions, anonymous functions and captured variables work in the hosted engines. Native indirect calls through a function value accept up to four explicit arguments. The native closure-call runtime also limits the sum of explicit arguments and captures to eight. Direct calls to named Lumen functions use a different path.

Windows DLL calls in the interpreter accept up to 16 arguments. Compile programs that need a callback pointer for the OS. The native callback pool has 256 slots (reclaimable via `cffi.callback_free`), and a callback accepts up to eight integer or pointer arguments. Callback errors are captured and read with `cffi.callback_error()`. [Calling C libraries](ffi.md)

## Calls from top-level code

Two examples in the syntax reference depend on where a call is made. Both work in the interpreter and both native backends when called from `fn main():`.

- The destructuring example calls `endpoints(xs)` to read the first and last entries of a list. Moving `let first, last = endpoints([3, 7, 9])` to file scope raises `cannot index this value` in native builds. Declaring the parameter as `xs: list` also makes that top-level call work. [Destructuring example](../syntax/variables.md#destructuring)
- The enum example calls `warmth(c)` to match `Color.Blue`. With the binding and call at file scope, the interpreter returns `"cool"` and both native builds return `nil`. [Enum example](../syntax/structs.md)

## Managed memory and concurrency

The native runtime supports multi-threaded OS threads (`thread.spawn` / `join` with closures or raw `@nogc` functions), persistent fork-join (`parallel.for_range`), and synchronization primitives (`sync.mutex_*`, `spinlock_*`, `barrier_*`, `channel_*`), using thread-local (`LUMEN_TLS`) GC/arena/exception state with global table locks and `atomic.*` operations. Note that threads spawned directly from external C code (not via `thread.spawn`) should avoid calling into GC-allocating Lumen code without calling thread init; the Rust interpreter supports OS-thread execution of native sync/atomics only in compiled native builds. [Memory management](memory.md) · [Systems and memory](../syntax/systems-and-memory.md)

## Target-specific behavior

Hosted native builds support x86-64 GNU/Linux and x86-64 Windows. Linux uses LLVM and the System V AMD64 ABI and currently emits executables only. The Windows assembly backend, hosted libraries and object outputs remain Windows-only. The release archive is built on Ubuntu 22.04 with a glibc 2.35 baseline and requires libffi.so.8. Curl is required for HTTP requests and package downloads. The Linux interpreter supports POSIX sockets, file-backed memory mappings, and dynamic library loading. Interpreter C calls support scalar and pointer signatures; aggregate-by-value C calls are rejected in interpreter and native builds, and interpreter callbacks are unsupported. Pass C structs through typed pointers. Linux self-update is unavailable; install a newer version from its release archive. Freestanding targets (`i686-unknown-none`, `x86_64-unknown-none`, `aarch64-unknown-none`, `x86_64-pc-windows-msvc`, `x86_64-unknown-uefi`) use their own LLVM lowering and entry points. [The interpreter and native backends](two-backends.md) · [Freestanding targets](drivers-and-kernels.md)
