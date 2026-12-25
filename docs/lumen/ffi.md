# Calling C libraries and DLLs

Lumen programs can declare C functions with an extern block. On x86-64 Linux and Windows, the tree-walking interpreter and strict bytecode VM share typed declarations, validation, library loading, and memory helpers. Native executables use the same declarations through the selected backend. The current change targets x86-64 Linux and Windows; the existing AArch64 call path has separate coverage. See the [engine support matrix](two-backends.md) and [implementation decisions and gate status](interpreter-ffi-implementation.md).

A native declaration is an unsafe boundary. The compiler cannot compare it with the function's actual C prototype. A wrong argument count, type, return type, or calling convention can corrupt memory or crash the process.

## Small runnable example

The shared fixture builds a .so on Linux or a .dll on Windows, then calls it from Lumen. See `examples/ffi/README.md`.

```sh
sh examples/ffi/run-linux.sh
```

On Windows, run `powershell -ExecutionPolicy Bypass -File examples/ffi/run-windows.ps1`. Both scripts require a C compiler and a `lumen` executable on `PATH`.

## Typed declarations

```lumen
extern "C":
    fn abs(x: i32) -> i32
    fn hypot(x: f64, y: f64) -> f64

print(abs(-5), hypot(3.0, 4.0))  # 5 5.0
```

A C function with the name of a builtin, such as `abs` here, replaces the
builtin in its file: `abs(1 << 40)` is an error, because it does not fit in an
`i32`. A function, a struct and a C function of one file cannot share a name. A
C function can be passed like any other: `[-1, -2].map(abs)`.

Without `from`, the functions come from the platform's C library. For another library write `extern "C" from "libpq.so.5":`, or the DLL's name on Windows.

Use the exact C widths. extern C and extern system are accepted by the parser; on the supported x86-64 targets they use the platform C ABI. Library names are platform-specific, so use separate source files or choose the name in the build system when targeting more than one operating system.

| Lumen type | C boundary behavior |
|---|---|
| nil | void return |
| bool, i8/u8 through i64/u64, int | An argument must keep its bits in the declared width, signed or not; see below. Narrow returns are normalized |
| c_int, c_uint, c_long, c_ulong, size_t, ssize_t | C widths: LP64 on Linux and LLP64 on Windows (long is 32-bit on Windows) |
| f32, f64 | C float or double, including mixed integer and floating-point arguments |
| ptr, typed pointer, function pointer | Native pointer word; takes an address, a `cffi.cbuf`, text or `nil` |
| str parameter | Pointer to NUL-terminated UTF-8, valid for the duration of the call. C that is told no length sees the text up to its first NUL. A `cffi.cbuf`, an address and `nil` are accepted too, as for a pointer |
| str return | Copies borrowed NUL-terminated UTF-8 without freeing it; NULL and invalid UTF-8 are errors |
| `str?` return | Like `str`, and NULL is `nil` |
| repr(C) struct pointer | Pass a writable cbuf with the native size and layout |
| repr(C) struct by value | Native executables (LLVM and ASM) pass and return it with the platform C ABI; the interpreter and VM reject it, so pass a pointer there |

### Which arguments a parameter takes

Every engine has the same rule. A number that would lose bits is an error, and so is a float where C wants an integer. A number that only changes its sign at the same width is fine, because flags and handles do that: `0x80000000` for an `i32`, `-5` for a `u64`.

| Parameter | Takes | Refuses, for example |
|---|---|---|
| i8, u8 | -128 to 255 | `300` |
| i16, u16 | -32768 to 65535 | `70000` |
| i32, u32 | -2147483648 to 4294967295 | `1 << 40`, `2.9`, `nil` |
| i64, u64, size_t | every integer, `nil`, a cbuf (its address) | `2.0`, `"5"` |
| bool | `true`, `false`, `0`, `1` | `2` |
| f32, f64 | every number | `"5"` |

```lumen
extern "C":
    fn labs(n: i32) -> i32

fn low_bits(n):
    return labs(n & 0xffffffff)   # says that only 32 bits are wanted

print(low_bits((1 << 40) + 7))    # 7
try:
    print(labs(1 << 40))
catch e:
    print(e)                      # FFI: labs argument 1 ('n') expected an integer from ...
```

A `@nogc` function has the numbers of C, so there an `i64` passed as an `i32` keeps its low bits without an error, as in C.

The interpreted engines support up to 16 native argument words.

End a parameter list with `...` for a C function that takes any number of arguments, such as `printf`. A float goes to C as a `double`, text as a pointer, and every other number as a 64-bit integer. As in C, the format has to match: `%f` needs a float, so write `3.0` or `n as f64`, not `3`. `examples/ffi/windows_variadic.lm` and `linux_variadic.lm` call `sprintf`.

Hosted Lumen already stores signed 64-bit integers, with native OBJ_INT64 promotion beyond its inline representation. Signed i64 returns preserve all 64 bits. An unsigned return above i64::MAX raises an overflow error; use ptr for opaque words or a cbuf output parameter for arbitrary unsigned bits. Pointer words retain their full width.

C must not retain a temporary string pointer after the call. A str is immutable and cannot be passed as writable pointer storage. Use a cbuf for writable memory or a pointer that must remain live beyond the call. Declare caller-owned heap strings as ptr and release them through the library's matching allocator. In particular, do not free a Windows CRT allocation through another runtime's allocator.

On Windows `lumen build` needs no import library: when the toolchain has none for `from "x.dll"`, it links against the DLL itself, found next to the source file or in the Windows system folder. Ship a third-party DLL in the same folder as the finished program.

## Structs by value in native executables

`lumen build` passes repr(C) structs to C and receives them from C by value, following the platform rules for each size: in registers, split across integer and floating-point registers, or through hidden memory. Calls from `@nogc` functions follow the same rules, and so do `@nogc` functions that C calls through a pointer. Freestanding code does too on x86-64 and arm64, in extern calls, calls through function pointers, `export fn` and functions passed to C with `&name`; on other freestanding targets a by-value struct is a compile error, so pass a pointer there.

```lumen,no-run: needs a compiled C library
repr(C) struct Pair:
    a: i32
    b: i32

extern "C" from "./pairs.dll":
    fn make_pair(a: i32, b: i32) -> Pair
    fn pair_sum(p: Pair) -> i64

fn main():
    let p = make_pair(5, 7)
    print(p.a, p.b)
    print(pair_sum(Pair(a: 15, b: 6)))
```

Bind a returned struct to a variable before reading its fields. `make_pair(5, 7).a` is a compile error that says to write `let p = make_pair(5, 7)` and then read `p.a`. The interpreter and the VM reject by-value structs with an error that names the function. Declare the parameter as a pointer and pass a cbuf when the same program has to run there.

`tests/interop/call_abi.py` checks these calls against a C driver on every engine. It covers mixed integer and float arguments, stack spills and struct sizes from 3 to 24 bytes.

A variable or parameter annotated with a repr(C) struct holds either kind of value: a Lumen struct such as `Pair(a: 15, b: 6)`, or C memory such as a returned struct or a cbuf. Fields read and write the same way for both, on every engine.

```lumen
repr(C) struct Point:
    x: i32
    y: i32

fn move_right(p: Point, by):
    p.x += by

let p: Point = Point(x: 1, y: 2)
move_right(p, 5)
print(p.x)                       # 6

let raw = cffi.cbuf(8)
let q: Point = raw
move_right(q, 5)
print(cffi.get_i32(raw, 0))      # 5
```

Ordinary code calls a `@nogc` function with struct arguments or results like an extern function: pass a Lumen struct or C memory, and bind a returned struct to a variable before reading its fields. A `@nogc` function with a slice, a vector, a by-value array or a 128-bit integer in its signature can only be called from other `@nogc` code, and says so.

## Generating bindings from a C header

`lumen bindgen` writes the `extern` block, structs and constants for a C library:

```text
lumen bindgen C:/msys64/mingw64/include/sqlite3.h -o sqlite3.lm --lib C:/msys64/mingw64/bin/libsqlite3-0.dll
```

`--lib` is the library file that programs load. On Windows give its path unless it is a system DLL, because `lumen run` does not search `PATH`. `-I <dir>` and `-D <macro>` work as they do for a C compiler, and `--prefix sqlite3_` keeps only the names that start with that text.

| C declaration | Binding |
| --- | --- |
| `const char *` parameter or result | `str?`: pass text or `nil`, get text or `nil` |
| `char *`, `void *`, pointer to a type the header does not define | `*u8`: a handle, a cbuf or `nil` |
| `T **`, such as `sqlite3 **out` | `*ptr`: pass an 8-byte cbuf, then read the pointer with `cffi.get_i64(slot, 0)` |
| enum type | `i32` (`u32` or `i64` when a value needs it); each enumerator is a constant |
| unnamed struct or union member | A record named after its parent and field, such as `event_detail` |
| a member or parameter named like a Lumen keyword | The name with `_` added: `type` becomes `type_` |

Bindings cover the header and the files it includes with `#include "..."`. Files included with `<...>` belong to other libraries, so only the records needed by value are copied from them.

Some C declarations have no Lumen equivalent: `long double`, `static inline` functions, records under `#pragma pack`, and functions whose name is a Lumen keyword. They are listed with the reason under `# Not bound:` at the end of the file.

`tests/interop/bindgen_headers.py` generates bindings for zlib, sqlite3 and curl, compares every record's size and alignment with the C compiler, and calls each library on every engine.

## Dynamic loading and buffers

import cffi provides `dlopen`, `dlsym`, `dlclose`, and `dlerror` for explicit dynamic loads. dlopen returns an opaque generational library token; dlsym returns an associated symbol token. Pass that symbol token to call_raw. Closing a library invalidates its symbol tokens immediately, so stale, closed, or double-closed handles cannot alias a later load. When `call_raw` invokes a symbol from an explicitly loaded library while one or more interpreted callbacks are active, that library is pinned to those callbacks. `dlclose` then defers OS unload until active calls finish and all callback pins are released by `callback_free` or engine shutdown. A failing load or lookup returns zero and dlerror describes it. Typed extern libraries are cached for the process lifetime.

`lumen run` loads the library of an `extern` block at the first call into it; a compiled program loads it at the start. So do not look for a library with `GetModuleHandle` before you call it: `dlopen` or `LoadLibrary` works in both.

On Windows, bare DLL names use LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, which excludes current-directory search. Pass an explicit path for application-local DLLs. Relative paths with a directory component are resolved to full paths; their sibling dependencies use LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR.

`cffi.call_raw(symbol, args, ret_kind)` invokes a resolved symbol with a list of up to 16 integer or pointer words, for example `cffi.call_raw(add, [20, 22], 0)`. It rejects Lumen float values before native entry; use typed `extern` declarations for floating-point arguments. Return kind 0 reads an integer or pointer word, 1 reads f64, 2 reads f32, and 3 returns nil; other values fail before native entry. When the symbol is an interpreted callback pointer, kind 0 is required for a word result and kind 3 for a void result, because callback signatures cannot return floats. This is a source compatibility change from `cffi.call_raw(symbol, args_buf, argc, ret_kind)`; migrate buffer words to an integer list.

`cffi.cbuf(n)` allocates a managed byte buffer. Use `cffi.set_*`, `cffi.get_*`, and `cffi.addr` to write or read fixed-width fields and pass an output buffer. Typed calls exclusively pin buffer arguments until native return, so reentrant code receives a borrow error instead of mutating a pinned buffer. Keep the owning buffer live while native code uses its address. An address obtained through addr alone cannot convey ownership or pinning to C. `cffi.set_i64` and `cffi.set_ptr` store the address if the value is a buffer or a string. A list, map, function or struct is an error for every `cffi.set_*`. See `examples/18_cbuf.lm`.

`cffi.str_ptr(s)` gives the address of the text of a string, with a NUL after it. It stays valid for as long as the string is in use.

`cffi.utf16_buf(text)` creates NUL-terminated UTF-16LE storage for Windows *W APIs; `cffi.utf16_read(buf)` copies and validates it. Embedded NULs, missing terminators, odd buffer sizes, and invalid surrogate sequences are errors. These helpers are UTF-16; Linux wchar_t is 32-bit.

`cffi.last_error()` returns errno on Linux or GetLastError on Windows, captured immediately after the most recent native call. The runtime clears the OS error value before entry. Its meaning depends on the native function's documented contract.

## Callbacks

Callbacks work on every engine, and are tested on x86-64 Windows and Linux. `cffi.callback(fn, sig)` accepts any mix of integer, boolean, and pointer arguments up to eight words and an integer, boolean, pointer, or void result. Declared narrow integer arguments and results are normalized at the boundary; floating-point signatures are rejected. Omitted signatures mean signed `i64` arguments and result, with arity inferred from the Lumen function; what a closure captured does not count. The signature must match the C function pointer exactly. `cffi.callback_f64(fn)` remains available only to compiled programs and uses a separate thunk with up to eight double arguments and a double return. Compiled `cffi.callback(fn)` keeps its existing runtime contract.

A word that a callback gets as `i64` can be negative even if C calls it unsigned: Windows passes some handles in `wparam` that way. Declare it `i64` in a function that you pass it on to, because `u64` refuses negative numbers.

A Lumen error or Rust panic at the callback boundary is captured; the callback returns zero and `cffi.callback_error()` consumes the pending error message. Since zero can be a valid callback result, check for an error after any native call that could invoke a Lumen callback. The interpreter and VM clear an unconsumed callback error at the start of the next outermost native call; nested calls made by a callback preserve the current error. `cffi.callback_error_clear()` clears it explicitly.

Interpreted callback release is non-blocking. Disconnect the callback from the native library before calling `cffi.callback_free`; in-flight calls finish with their rooted callable, later stale calls return zero, and a retired thunk address is never reused. Compiled callbacks retain the native runtime's existing pool contract.

The callback bridge does not dispatch worker-thread calls onto the registration thread. Engine generations invalidate interpreted callback roots when an engine exits. `cffi.callback_stats(cb)` reports `active`, `in_flight`, `rejected_calls`, and the last `rejection_reason`; rejection details are readable on the registering thread. Stale calls return zero. Each argument arity and return class has a 64-registration process-lifetime limit because retired static thunk addresses cannot be safely reassigned. Disconnect native registrations before `cffi.callback_free`; compiled callbacks retain the native runtime's existing pool contract. Use `lumen build` for desktop applications whose event-loop callback lifetime is tied to native widgets or windows.

## COM and native examples

`cffi.vcall` calls a Windows COM vtable entry using raw argument words; `cffi.guid` creates a GUID buffer. See `examples/com/com_demo.lm`, `examples/win32ui/demo.lm`, and `examples/DirectX/d2d_demo.lm`. For building a Lumen DLL, see `dlls.md`.

A native access violation cannot be caught with `try`. A compiled program flushes its output, prints `runtime error[E0006]: invalid memory access` with the source location, and exits with status 1; under `lumen run` it can end the process with no message. FFI declarations are promises about the native ABI, and a mismatch can terminate the process. Disconnect callbacks before freeing their slots.
