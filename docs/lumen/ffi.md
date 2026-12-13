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

## Match the native signature

| Lumen declaration | Native representation |
|---|---|
| `f32` | C `float`, passed and returned at single precision |
| `f64` | C `double`, passed and returned at double precision |
| `i64` | Integer argument or result. A result used in Lumen must fit its hosted integer representation to preserve its value. |
| `str` parameter | Pointer to NUL-terminated bytes for the call. Pass a length separately for an API that consumes counted bytes. |
| `-> nil` or omitted return annotation | C `void`. The Lumen call produces `nil`. |

Declare the exact widths expected by the native API. The interpreter’s flat DLL calls support at most four arguments, and the assembly backend supports up to 16. The LLVM backend emits a typed call from the declared signature. Both native backends can call Windows APIs with wider signatures such as `CreateWindowExA`. Ordinary Lumen calls through a function value have their own argument limits. [Execution limits](limitations.md)

## Buffers, COM and callbacks

- `cffi.cbuf(n)` creates a managed byte buffer. Use `cffi.set_*` and `cffi.get_*` at byte offsets for fields or output parameters. `cffi.addr(buffer)` obtains the buffer address. Keep the owning buffer live while native code uses it. [Buffer example](../../examples/18_cbuf.lm)
- `cffi.vcall(object, slot, args, ret_kind)` invokes a COM vtable entry. Supply the arguments after `this` as eight-byte words in a buffer, or pass `nil` for zero arguments. Return kind `1` reads a double from the floating-point return register. `cffi.guid` prepares a Windows interface ID. [COM example](../../examples/com/com_demo.lm)
- `cffi.callback(f)` obtains a native function pointer for a callback with up to four integer or pointer arguments. It requires a native build. The runtime holds registered callbacks in a pool of 16 slots, so register a long-lived callback once and reuse its address. [Callback example](../../examples/callback/callback_demo.lm)

For complete Win32, Direct2D and DirectWrite usage, see the Windows examples. [Direct2D demo](../../examples/DirectX/d2d_demo.lm) · [Dodge game](../../examples/dodge/README.md) · [Standard-library reference](../syntax/stdlib.md)
