# Calling C libraries and DLLs

Linux interpreter FFI uses libffi with the System V AMD64 ABI. It supports scalar and pointer arguments and return values, including mixed integer and floating-point calls. Aggregate-by-value calls are rejected in Linux interpreter and native builds; pass `repr(C)` structs through typed pointers instead. Interpreter callbacks are not supported. Native Linux executables call scalar and pointer C signatures through LLVM. The runtime dynamic loader uses libdl. These Linux APIs require libffi.so.8 at runtime and libffi development headers when building the compiler. A `str` argument is backed by temporary NUL-terminated storage valid for the duration of that call. For native code that keeps a pointer, pass a `cffi.cbuf` or another explicitly persistent allocation and keep it alive for as long as the library uses it.

On Linux, declare functions from a shared object with `extern "C" from "libm.so.6":`; the interpreter resolves calls with libffi and native builds link the declared shared object. The runnable Linux example [`examples/17_ffi_linux.lm`](../../examples/17_ffi_linux.lm) demonstrates mixed floating-point/integer calls and single-precision returns. A Windows x86-64 program can call exported functions using `extern "C"` or `extern "system"`. Use `cffi` for buffers, COM method calls and callback pointers. To call Lumen **from** a C program, build a library with typed exports on Windows. [Building and calling a Windows library](dlls.md)

## Declare a function

The library name and signature identify the function at the boundary. Here `sqrt` takes one C `double` and returns a `double`.

```lumen
extern "C" from "libm.so.6":
    fn sqrt(x: f64) -> f64

fn main():
    print(sqrt(144.0))
```

This Linux example prints `12.0`. The interpreter resolves the symbol with libffi. Native Linux builds link the declared shared object. On Windows, use a DLL name such as `msvcrt.dll`; the interpreter uses the Windows DLL loader, and native builds need the corresponding import library at link time and the DLL at runtime.

## Match the native signature

| Lumen declaration | Native representation |
|---|---|
| `f32` | C `float`, passed and returned at single precision |
| `f64` | C `double`, passed and returned at double precision |
| `i64` | Integer argument or result. A result used in Lumen must fit its hosted integer representation to preserve its value. |
| `str` parameter | Pointer to NUL-terminated bytes for the call; the temporary storage remains valid only during the call. Pass a length separately for an API that consumes counted bytes. |
| `-> nil` or omitted return annotation | C `void`. The Lumen call produces `nil`. |

Declare the exact widths expected by the native API. Linux interpreter FFI uses libffi with the System V AMD64 calling convention. Windows interpreter, assembly, and LLVM FFI use the Win64 ABI. The Windows backends support up to 16 arguments via `cffi`; ordinary Lumen closure calls support up to 12 explicit arguments (16 total slots including captures). [Execution limits](limitations.md)

## Dynamic loading, buffers, COM and callbacks

- `cffi.dlopen(path) -> ptr`, `cffi.dlsym(lib, name) -> ptr`, `cffi.dlclose(lib) -> bool`, `cffi.dlerror() -> str`: load shared libraries dynamically at runtime, resolve symbol addresses, and inspect loader errors. Linux typed extern libraries stay loaded for the process lifetime so pointer returns remain valid.
- `cffi.call_raw(fn_ptr, args_buf, argc, ret_kind)`: invoke any dynamically resolved function pointer with up to 16 eight-byte argument words (supporting `ptr` or `cffi.cbuf` for `args_buf`; `ret_kind` `0 = i64`, `1 = f64`, `2 = f32`, `3 = void`). On Linux, argument words carry integers or pointers; use typed extern declarations for floating-point arguments. Integer-only variadic functions can be called through this raw interface; typed variadic declarations and aggregate-by-value calls are unavailable.
- `cffi.cstr_read(p) -> str` and `cffi.bytes_read(p, len) -> str`: marshal C strings or counted byte slices back into Lumen strings.
- `cffi.cbuf(n)` creates a managed byte buffer. Use `cffi.set_*` and `cffi.get_*` at byte offsets for fields or output parameters. `cffi.addr(buffer)` obtains the buffer address. Keep the owning buffer live while native code uses it. [Buffer example](../../examples/18_cbuf.lm)
- `cffi.vcall(object, slot, args, ret_kind)` invokes a COM vtable entry. Supply the arguments after `this` as eight-byte words in a buffer, or pass `nil` for zero arguments. Return kind `1` reads a double from the floating-point return register. `cffi.guid` prepares a Windows interface ID. [COM example](../../examples/com/com_demo.lm)
- `cffi.callback(f)` obtains a native function pointer for a callback (256-slot pool). Native callbacks accept up to eight integer or pointer arguments and return an integer or pointer. Release slots with `cffi.callback_free(cb_ptr)`. [Callback example](../../examples/callback/callback_demo.lm)

Native callbacks catch Lumen raises and runtime errors at the C boundary. A failed callback returns zero and stores its first error message in thread-local state; `cffi.callback_error()` returns and clears that message, or returns `nil` when there is no pending error. Disconnect the native handler and wait for in-flight calls before freeing its callback pointer. The runtime does not associate callback slots with native widget lifetimes, and callback_error() must be read on the callback's attached Lumen thread. UI applications should register callbacks only on the UI thread.

For complete Win32, Direct2D and DirectWrite usage, see the Windows examples. [Direct2D demo](../../examples/DirectX/d2d_demo.lm) · [Dodge game](../../examples/dodge/README.md) · [Standard-library reference](../syntax/stdlib.md)
