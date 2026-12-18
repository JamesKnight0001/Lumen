# Calling C libraries and DLLs

A Windows x86-64 Lumen program can call exported C functions using `extern "C"` or `extern "system"`. Use `cffi` for buffers, COM method calls and callback pointers. To call Lumen **from** a C program, build a library with typed exports. [Building and calling a Windows library](dlls.md)

## Declare a function

The DLL name and signature identify the function at the boundary. Here `sqrt` takes one C `double` and returns a `double`.

```lumen
extern "C" from "msvcrt.dll":
    fn sqrt(x: f64) -> f64

fn main():
    print(sqrt(144.0))
```

The output is `12.0`. The interpreter uses the Windows DLL loader. Native builds add a link flag for the declared library, so the linker needs the corresponding import library and the executable needs the DLL when it runs. The repository has a working example that also mixes integer and floating-point parameters. [Floating-point DLL calls](../../examples/17_ffi_float.lm)

## Link a static C library

A C library compiled to an archive links into native builds with `-L` and `-l`:

```powershell
gcc -O2 -c vecmath.c -o vecmath.o
ar rcs libvecmath.a vecmath.o
lumen build main.lm -L . -l vecmath -o main.exe
```

```lumen
extern "C" from "vecmath":
    fn vm_fib(n: i64) -> i64
    fn vm_strlen(s: str) -> i64

fn main():
    print(vm_fib(20))              # 6765
    print(vm_strlen("hello lumen"))  # 11
```

Both the LLVM and assembly backends link it. The interpreter and VM can only load libraries dynamically, so when `lumen run` finds the declared library beside the program as `lib<name>.a`, `<name>.a` or `<name>.lib` with no `<name>.dll`, it builds the program natively, links the archive, and runs the result. `LUMEN_RUN_NATIVE=0` disables this.

## Match the native signature

| Lumen declaration | Native representation |
|---|---|
| `f32` | C `float`, passed and returned at single precision |
| `f64` | C `double`, passed and returned at double precision |
| `i64` | Integer argument or result. A result used in Lumen must fit its hosted integer representation to preserve its value. |
| `i8`, `i16`, `i32`, `u8`, `u16`, `u32` | C integer of that width. A result is sign- or zero-extended from that width, since the C ABI leaves the higher bits of the return register undefined: `-> i32` of `-7` is `-7` and `-> u8` of `511` is `255`. |
| `bool` | C `bool` (`_Bool`): the low byte of the result, nonzero is `true`. For a C function that returns `int` as a truth value, declare `i32` and compare with `0`. |
| `str` parameter | Pointer to NUL-terminated bytes for the call. Pass a length separately for an API that consumes counted bytes. |
| `-> nil` or omitted return annotation | C `void`. The Lumen call produces `nil`. |
| `repr(C)` struct parameter | The struct by value. Pass a Lumen value of that struct, a `cffi.cbuf` holding its bytes, or a pointer to them. A struct value is written field by field at the C offsets. A struct with nested structs, arrays or bitfields must be passed as a buffer or pointer. |
| `repr(C)` struct result | A `cffi.cbuf` holding the returned bytes. Read fields through a typed pointer: `let r = cffi.addr(f()) as *Vec2`, then `r.x`. |

Declare the exact widths expected by the native API. The interpreter, assembly backend, and LLVM backend all support up to 16 Win64 arguments via `cffi`, and ordinary Lumen closure calls support up to 12 explicit arguments (16 total slots including captures). [Execution limits](limitations.md)

## Structs by value

C functions that take small structs by value, such as a 2D vector or a color, take a Lumen value of the matching `repr(C)` struct:

```lumen
import cffi

repr(C) struct Vec2:
    x: f32
    y: f32

extern "C" from "geom":
    fn vec2_add(a: Vec2, b: Vec2) -> Vec2
    fn vec2_len(v: Vec2) -> f32

fn main():
    print(vec2_len(Vec2(3.0, 4.0)))                        # 5.0
    let sum = cffi.addr(vec2_add(Vec2(1.0, 2.0), Vec2(0.5, 0.5))) as *Vec2
    print(sum.x, sum.y)                                     # 1.5 2.5
```

All four engines lay the struct out the same way, using the C rules for each field's size and alignment.

## Dynamic loading, buffers, COM and callbacks

- `cffi.dlopen(path) -> ptr`, `cffi.dlsym(lib, name) -> ptr`, `cffi.dlclose(lib) -> bool`, `cffi.dlerror() -> str`: load `.dll` plugins dynamically at runtime, resolve symbol addresses, and inspect loader errors.
- `cffi.call_raw(fn_ptr, args_buf, argc, ret_kind)`: invoke any dynamically resolved function pointer with up to 16 eight-byte argument words (supporting `ptr` or `cffi.cbuf` for `args_buf`; `ret_kind` `0 = i64`, `1 = f64`, `2 = f32`).
- `cffi.cstr_read(p) -> str` and `cffi.bytes_read(p, len) -> str`: marshal C strings or counted byte slices back into Lumen strings.
- `cffi.cbuf(n)` creates a managed byte buffer. Use `cffi.set_*` and `cffi.get_*` at byte offsets for fields or output parameters. `cffi.addr(buffer)` obtains the buffer address. Keep the owning buffer live while native code uses it. [Buffer example](../../examples/18_cbuf.lm)
- `cffi.vcall(object, slot, args, ret_kind)` invokes a COM vtable entry. Supply the arguments after `this` as eight-byte words in a buffer, or pass `nil` for zero arguments. Return kind `1` reads a double from the floating-point return register. `cffi.guid` prepares a Windows interface ID. [COM example](../../examples/com/com_demo.lm)
- `cffi.callback(f)` obtains a native function pointer for a callback (256-slot pool). Release slots with `cffi.callback_free(cb_ptr)`. [Callback example](../../examples/callback/callback_demo.lm)

Native callbacks catch Lumen raises and runtime errors at the C boundary. A failed callback returns zero and stores its first error message in thread-local state; `cffi.callback_error()` returns and clears that message, or returns `nil` when there is no pending error. Disconnect the native handler and wait for in-flight calls before freeing its callback pointer. The runtime does not associate callback slots with native widget lifetimes, and callback_error() must be read on the callback's attached Lumen thread. UI applications should register callbacks only on the UI thread.

For complete Win32, Direct2D and DirectWrite usage, see the Windows examples. [Direct2D demo](../../examples/DirectX/d2d_demo.lm) · [Dodge game](../../examples/dodge/README.md) · [Standard-library reference](../syntax/stdlib.md)
