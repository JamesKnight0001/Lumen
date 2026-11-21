# What Lumen is

Lumen is a small, fast language that bridges Python-clean high-level ergonomics and C/Rust-class low-level systems power. If you've written Python, you can read it on sight: significant indentation, `fn` instead of `def`, no mandatory semicolons, no curly braces. Underneath, `lumen build` turns your program into standalone native x86-64 machine code - or a C-ABI `.dll`/`.a` library, a bare-metal x86 Multiboot kernel (`.elf`), or a native Windows kernel driver (`.sys`).

## The Thirty-Second Tour

```lumen
const MASK: i64 = 0xFF

fn main():
    let total = 0
    for i in 1..101:
        total += (i & MASK)
    print(f"1 + 2 + ... + 100 = {total}")
```

```sh
$ lumen run sum.lm
1 + 2 + ... + 100 = 5050
```

## What's in the Box

- **High-level values**: integers (`0x`/`0b`/`0o`/decimal), floats, booleans, strings, f-strings, lists, comprehensions, maps, structs, `enum` types, closures, and `nil`.
- **Clean control flow**: `if` / `elif` / `else`, `while`, `for`, `break`, `continue`, `match` / `case` pattern matching, ternary `x if cond else y`, and `try` / `catch` / `raise`.
- **Systems & raw memory**: `const` compile-time constants, bitwise & shift operators (`& | ^ ~ << >>`), `unsafe:` blocks, `repr(C)` and `repr(C, packed)` structs, `volatile` MMIO fields, `[T; N]` inline fixed arrays, typed raw pointers `*T` / `**T`, layout intrinsics (`sizeof`, `alignof`, `offsetof`), and the 42-function `mem` module.
- **Native FFI & C ABI v2**: call C functions in any DLL via `extern "C"` / `extern "system"` (supported in **both** the LLVM and asm backends), invoke COM/DirectX vtables (`cffi.vcall`), register OS callbacks (`cffi.callback`), or export Lumen functions as a Windows `.dll` or `.a` static library.
- **Freestanding Kernels & Drivers**: compile no-CRT, no-GC bare-metal x86 kernels (`--kind freestanding --target i686-unknown-none`) with `io.*` port I/O and `cpu.*` instructions, or native 64-bit Windows `.sys` kernel drivers (`--kind freestanding --target x86_64-pc-windows-msvc`).

## The Byte-Identical Contract

Lumen has **three execution paths required to agree to the byte**:

1. `lumen run`: tree-walking reference interpreter
2. `lumen build`: LLVM IR backend (`clang` + `ld.lld` / `lld-link`, default)
3. `lumen build --backend asm`: hand-written x86-64 assembly backend (`gcc`)

Every change is gated by:
- `cargo test` (171 unit + 32 integration tests)
- `cargo clippy --all-targets -- -D warnings` (zero-warning policy)
- `python tests/run_tests.py` (72-test 3-way differential conformance suite)
