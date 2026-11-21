# Lumen v0.79.0

A fast, expressive programming language with Python-clean syntax, C-level native performance, and full systems/driver programming capabilities.

Two ways to run:

* **Interpret** source (`lumen run`) - instant execution with rich source diagnostics
* **Compile** to native code (`lumen build`) - standalone Windows `.exe` executables, C-ABI `.dll` / `.a` libraries, bare-metal x86 Multiboot `.elf` kernels, and native Windows `.sys` kernel drivers

Both compiled backends (`llvm` by default, `asm` fallback) share the same semantics and pass a 72-test 3-way differential conformance suite (`interp == llvm == asm == expected`).

```lumen
repr(C)
struct Particle:
    x: f32
    y: f32
    vx: f32
    vy: f32

fn step(p: *Particle, n: i64, dt: f64):
    unsafe:
        for i in 0..n:
            p[i].x = p[i].x + p[i].vx * dt
            p[i].y = p[i].y + p[i].vy * dt

fn main():
    print(2 ** 10)                 # 1024
    print(0xDEAD_BEEF & 0xFFFF)    # 48879
    print("ell" in "hello")        # true
```

## Install

Use the graphical [**Lumen Installer v1.4.0**](https://github.com/JamesKnight0001/Lumen_installer) to install `lumen.exe`, the **Lumenlance v1.6.0** LSP server, the **Lumen-LLVM 21.1.6** native/driver toolchain (`clang`, `ld.lld`, `lld-link`, `llvm-ar`), and the **Lumen v0.19.0** VS Code extension into `%LOCALAPPDATA%\Lumen`.

### Build from source

```sh
cd compiler
cargo build --release
```

```sh
lumen run examples/01_hello.lm
lumen build examples/01_hello.lm -o hello.exe
lumen build mathlib.lm --kind cdylib -o mathlib.dll
lumen build mathlib.lm --kind staticlib -o mathlib.a
lumen build kernel.lm --kind freestanding --target i686-unknown-none -o kernel.elf
lumen build driver.lm --kind freestanding --target x86_64-pc-windows-msvc -o driver.sys
```

## Commands

| Command | Description |
| --- | --- |
| `lumen run <file>` | Interpret a program |
| `lumen build <file>` | Compile to a native executable (LLVM by default; `--backend asm` for GCC); `--kind exe\|cdylib\|staticlib\|obj\|freestanding` |
| `lumen repl` | Interactive REPL |
| `lumen -c "<src>"` | Run inline source |
| `lumen check <file>` | Parse and compile-check all backends |
| `lumen emit [--backend llvm\|asm] <file>` | Emit generated LLVM IR or x86-64 assembly |
| `lumen install [pkg]` | Install packages into `lumen_modules/` |
| `lumen venv <dir>` | Create an isolated package environment |
| `lumen update` | Download + install a newer compiler |
| `lumen doctor [--json]` | Check native-build toolchain readiness (`clang`, `ld.lld`, `lld-link`, `gcc`, `windres`) |
| `lumen decls <file>` | Emit declaration spans as TSV for editor tooling |
| `lumen ast <file>` | Print parsed AST |
| `lumen tokens <file>` | Print token stream |

## Language Features

* **High-level ergonomics**: integers, floats, strings, f-strings, lists, comprehensions, maps, structs, `impl` methods, `enum` types, closures, destructuring (`let a, b = pair`, `for k, v in m.items()`), `match` / `case`, `try` / `catch` / `raise`, relative imports (`.mod` / `..mod`), default function arguments.
* **Systems & low-level memory**:
  * Compile-time constants (`const NAME: T = expr`)
  * Hex (`0xDEAD_BEEF`), binary (`0b1010_0101`), and octal (`0o755`) literals with `_` separators
  * Full bitwise & shift operators (`&`, `|`, `^`, `~`, `<<`, `>>`) and compound assignments (`&=`, `|=`, `^=`, `<<=`, `>>=`, `%=`)
  * `repr(C)` and `repr(C, packed)` structs with fixed-width types (`i8..i64`, `u8..u64`, `f32`, `f64`), `volatile` MMIO fields, and inline fixed arrays `[T; N]`
  * Typed raw pointers (`*T`, `**T`, `ptr`), dereference read/write (`*p = v`), pointer indexing (`p[i].field`), and `unsafe:` blocks
  * Compile-time layout intrinsics: `sizeof(T)`, `alignof(T)`, `offsetof(Struct, field)`
  * Raw memory module `mem.*` (42 functions: `alloc`, `realloc`, `free`, `copy`, `set`, `cmp`, `null`, `fence`, typed `read_*`/`write_*`, volatile `vread_*`/`vwrite_*`)
* **Foreign Function Interface & C ABI v2**:
  * `extern "C"` and `extern "system"` FFI supported natively in **both** the default LLVM backend and the x86-64 asm backend, plus COM vtable calls (`cffi.vcall`) and OS callbacks (`cffi.callback`).
  * Typed C ABI v2 exports (`--kind cdylib`, `staticlib`, `obj`) with auto-generated `.h` headers, `.def` files, handles, allocator injection, and fallible status returns.
* **Freestanding Kernels & Windows Drivers**:
  * `--kind freestanding --target i686-unknown-none`: Multiboot x86 ELF kernels with `io.in8..out32` port I/O and `cpu.hlt/cli/sti/pause`.
  * `--kind freestanding --target x86_64-pc-windows-msvc`: Native PE32+ Windows `.sys` kernel drivers (`DriverEntry`, linked with `lld-link /DRIVER /SUBSYSTEM:NATIVE /NODEFAULTLIB`).

Built-in modules: `math`, `os`, `json`, `rand`, `time`, `net`, `cffi`, `mem`, `io`, `cpu`.

## Performance

Measured on Windows x86-64 (LLVM/clang 21.1.6, GCC 16.1, rustc 1.96, OpenJDK 25, Node 24, CPython 3.14), best-of-5 wall-clock (`python bench/bench.py` and `plan/tests/bench_particles.lm`):

| Workload | Lumen (`llvm`) | C `-O2` | Rust `-O` | Java | Node | Python |
|---|---:|---:|---:|---:|---:|---:|
| `fib(35)` recursion | **35 ms** | 21 ms | 29 ms | 96 ms | 178 ms | 1244 ms |
| float reduce, 5×10⁷ iters | **54 ms** | 53 ms | 53 ms | 184 ms | 110 ms | 4684 ms |
| int loop + modulo, 5×10⁷ | **56 ms** | 54 ms | 57 ms | 133 ms | 164 ms | 4900 ms |
| hash-map build+lookup, 10⁶ | **19 ms** | 12 ms | 28 ms | 115 ms | 109 ms | 170 ms |
| 100k `repr(C)` `f32` particles × 200 frames | **46.5 ms** | 45.8 ms | - | - | - | - |

* **Tied with C `-O2`** on float reduction (`1.02x C`), integer loops (`1.04x C`), and `repr(C)` `f32` game particle simulation (`46.50 ms` vs `gcc -O2` `45.77 ms` / `clang -O2` `47.21 ms`).
* **Faster than Rust's `std::collections::HashMap`** on 10⁶ integer hash-map insertions + lookups (`19 ms` vs `28 ms`) via flat 16-byte `LumenMapEntry` tables with SplitMix64 hashing.
* **48-bit `fastcc i48` workers** allow LLVM's `TailRecursionElimination` pass to turn recursive accumulators into register loops (`fib(35)` in `35 ms`).

## Documentation

* [`docs/README.md`](docs/README.md) - Documentation index
* [`docs/lumen/`](docs/lumen/) - Language architecture, backends, memory, performance, FFI, DLLs, and kernel drivers
* [`docs/syntax/`](docs/syntax/) - Complete syntax, systems/memory, and standard-library reference

## Author & License

James Phifer (`JamesKnight0001`) - MIT License
