# Building and calling a Windows library

This page describes producing a DLL from Lumen. To call an existing DLL from a Lumen program, declare its exported functions with extern C and run with lumen run --interp, or build a native executable. See Calling C libraries and DLLs (ffi.md) for the interpreter FFI limits and a runnable fixture. The declaration must match the real native ABI; a mismatch can corrupt memory or crash the process. Disconnect native callbacks before calling cffi.callback_free; interpreted release tracks in-flight callbacks internally, while compiled callback pools retain their existing contract.

Use `--kind cdylib` when a C or C++ application needs to call Lumen code through a Windows DLL. The generated header describes C ABI version 3. Hosted initialization runs lazily on the first exported call, including any top-level Lumen statements.

## Build a library and call it from C

Save this source as `structlib.lm`. The pointer parameter in `scale` refers to storage owned by the C caller.

```lumen
repr(C) struct Vec2:
    x: f64
    y: f64

export fn add(a: i64, b: i64) -> i64:
    return a + b

export unsafe fn scale(v: *Vec2, k: f64) -> nil:
    v.x = v.x * k
    v.y = v.y * k

export fn greet(name: str) -> str:
    return f"hello, {name}!"

export fallible fn divide(a: i64, b: i64) -> i64:
    if b == 0:
        raise "division by zero"
    return a / b
```

Save the following C program as `consumer.c` in the same directory.

```c
#include <stdio.h>
#include "structlib.h"

int main(void) {
    Vec2 point = { 2.0, 3.0 };
    scale(&point, 2.0);
    char *message = greet("world", 5);
    printf("%s (%.0f, %.0f)\n", message, point.x, point.y);
    lumen_string_free(message);
    return 0;
}
```

With a Windows x86-64 MinGW C compiler on `PATH`, build and run both programs.

```powershell
lumen build structlib.lm --kind cdylib -o structlib.dll
gcc consumer.c structlib.dll.a -o consumer.exe
.\consumer.exe
```

The output is `hello, world! (4, 6)`. A successful build writes `structlib.dll`, the generated `structlib.h` and `structlib.def`, and the GNU import library `structlib.dll.a`. The definition file maps each public C name to a generated `lumen_export_<name>` wrapper. Use `objdump -p structlib.dll` to inspect the PE export table.

Both native backends support hosted libraries. A static archive includes a compiled copy of the runtime and a companion C header. A standalone relocatable object contains the compiled library code and requires the hosted runtime at final link.

```powershell
lumen build structlib.lm --kind staticlib -o structlib.a
lumen emit structlib.lm --kind obj -o structlib.o
```

## C ABI version 3

| Lumen declaration | C boundary | Ownership or conversion |
|---|---|---|
| `i8` through `i64`, `u8` through `u64` | Corresponding fixed-width C integer | Hosted calculations operate on signed 64-bit values. |
| `f64` | `double` | IEEE-754 binary64. |
| `-> nil` | `void` | A fallible `nil` export still returns its status. |
| `str` parameter | `const char *` and `size_t` | The library copies the specified bytes, including embedded NULs. |
| `-> str` | `char *` | The caller receives a NUL-terminated copy and releases it with `lumen_string_free`. |
| `ptr`, `*T` | `void *` or the declared C pointer | Use `export unsafe fn` for raw pointer parameters or results. Supported pointees include C scalar types and `repr(C)` structs. |
| `handle` | `uint64_t` | An opaque token keeps a managed value alive in the library until release. |
| `repr(C)` struct by value | The same struct by value, passed under the platform C calling convention | The export receives its own copy. Field reads and writes inside the export use that copy. |
| `export fallible fn` | `int32_t` status and, for a result, an output pointer | `0` is success. On a caught error, the result stays untouched and the status is `1`. |

Exports require declared parameter and return types on free functions and explicit arguments at every C call. Names must be C identifiers. Reserved names include `main` and the `lumen_` and `lm_` prefixes. Compile-time C header assertions cover the size, alignment and offsets of `repr(C)` and `repr(C, packed)` layouts, including nested structs and fixed arrays. Pass or return structs through a pointer. [Systems and memory](../syntax/systems-and-memory.md)

A scalar field declared `volatile status: u32` becomes a volatile C member in the generated header. The LLVM backend emits volatile loads and stores for that field. Packed layouts can place fields at unaligned offsets.

## Handles and error ownership

Add the following definitions to the same Lumen source to keep a managed object across calls.

```lumen
struct Counter:
    value: i64

export fn counter_new(start: i64) -> handle:
    return Counter(value: start)

export fallible fn counter_add(h: handle, d: i64) -> i64:
    let c = handle_get(h)
    c.value = c.value + d
    return c.value
```

The generated C header declares `lumen_handle_release` for this library. Release each token when the host finishes using it. A released handle is rejected on a later use. `lumen_last_error()` returns the last caught error message for a fallible export. Read it before making another call. An uncaught runtime error in an ordinary export terminates the process.

## Allocator, threading, and generated bindings (ABI v3)

- **Types**: ABI v3 adds native `f32` (`float`) and `bool` (`#include <stdbool.h>`) parameters and return values alongside `i8..u64`, `f64`, `str`, `ptr`, `repr(C)` structs by value, `*ReprCStruct`, and `handle`.
- **Auto-generated Lumen bindings**: building `--kind cdylib -o mylib.dll` writes `mylib.extern.lm` with ready-to-import `extern "C" from "mylib.dll":` signatures alongside `mylib.h` and `mylib.def`.
- **Custom Allocator**: A C host can fill in the `LumenAllocator` structure from the generated header and call `lumen_set_allocator` before the first export call. The setter returns `0` for success, `-1` for an invalid table and `-2` after runtime allocation has begun. The allocator supplies managed values (strings, lists, maps, structs, closures and C buffers) and the strings that exports return. Every block it supplies goes back through its `free` or `realloc`. Some internal tables and I/O scratch buffers use the C library heap.
- **Garbage collection in exports**: Each export call scans the stack of the call in progress, so calls may come from any depth of the host's stack. After an export converts its result to the C type, the runtime collects garbage once enough has been allocated. A host that calls an export in a loop therefore keeps a bounded heap. With the host in `tests/dll/gc_host.c` on Windows x86-64, 2,000,000 calls of an export returning `str([x, x + 1])` left 373 blocks allocated (LLVM backend); before this behavior, each call left 4. Exports called from a nested call (Lumen calls C, which calls another export) defer both steps to the outermost call.
- **Multi-thread Attachment**: Any thread of the host can call the exports, several at a time, and can end without telling the library. A thread that makes many calls can call `lumen_thread_attach()` once before them, which keeps its tables between the calls, and must then call `lumen_thread_detach()` before it ends to give them back. Kernel driver entry points use the separate freestanding backend. [Build reports](toolchain.md) · [Freestanding and driver images](drivers-and-kernels.md)
