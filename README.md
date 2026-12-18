# Lumen

Lumen also supports x86-64 GNU/Linux. The interpreter runs directly, and hosted native programs compile through LLVM/Clang and LLD. Start with the [Linux install and platform guide](README-linux.md) for release archives, dependencies, and supported features.

Lumen is an indentation-based language with a Rust interpreter and a compiler for native code. Run a `.lm` file directly while developing, or build a Windows or Linux x86-64 executable. Windows also supports C-compatible libraries and a freestanding subset for kernels and drivers. [Documentation](docs/README.md)

```lumen
fn square(n) = n * n

fn main():
    let squares = [square(n) for n in 1..5]
    print(squares)  # [1, 4, 9, 16]
```

## Run your first program

From the Lumen repository root on Windows, build the current compiler with Cargo and run the included hello-world program. The path in these PowerShell commands selects the binary from this checkout. Linux release and source-build instructions are in the [Linux guide](README-linux.md).

```powershell
cargo build --release --manifest-path .\compiler\Cargo.toml
$lumen = (Resolve-Path .\compiler\target\release\lumen.exe).Path
& $lumen run .\examples\01_hello.lm
```

The program prints `Hello from Lumen!`. To compile it, check the available native tools, build an executable, and run it.

```powershell
& $lumen doctor --json
& $lumen build .\examples\01_hello.lm -o hello.exe
.\hello.exe
```

The Windows installer can put `lumen` on your path and install the editor tools. For a build from source, the interpreter runs inside the Rust binary. A hosted native build also needs the tools for the selected backend. [Installer](https://github.com/JamesKnight0001/Lumen_installer) · [Toolchain guide](docs/lumen/toolchain.md)

## Language and execution

| Task | Where to start |
| --- | --- |
| Write scripts with functions, closures, lists, and ordered maps | [Syntax reference](docs/README.md#language-reference) · [Functions example](examples/08_functions.lm) |
| Try an expression interactively or check a file | Use `lumen repl`, `lumen -c 'print(2 ** 10)'`, or `lumen check file.lm`. [CLI guide](docs/lumen/running.md) |
| Choose a hosted native backend | LLVM uses clang and lld. Select the x86-64 assembly backend with `lumen build file.lm --backend asm`. [Execution modes](docs/lumen/two-backends.md) |
| Build a game or a local service | Dodge uses Direct2D for its Windows client and shares a deterministic simulation with its replay-verifying score server. [Build and play Dodge](examples/dodge/README.md) |
| Build a native desktop app | The experimental Linux GTK4 and Windows Win32 modules share a notes-app contract, native controls, event loops, close/resize callbacks, and callback error capture. Start with lumen new --template desktop. [Desktop UI design and status](docs/lumen/desktop-ui.md) · [Examples and packaging](examples/desktop/) |
| Call native code or export a library | Use typed `extern` declarations, `repr(C)` layouts, and the compiler's library output modes. [FFI](docs/lumen/ffi.md) · [Building a DLL](docs/lumen/dlls.md) |
| Work without the hosted runtime | The freestanding targets produce i686 Multiboot images and x86-64 Windows driver images. [Supported subset and targets](docs/lumen/drivers-and-kernels.md) |
| Understand runtime cost | The performance guide describes numeric specialization, ordered-map deletion, and measured workloads. [Performance and benchmarks](docs/lumen/performance.md) |

## Contributing and using AI tools

The Rust crate is in `compiler/`. From this repository root, run `cargo test --manifest-path compiler/Cargo.toml`. The verification guide also covers the interpreter, native builds, and the local differential runner. [Compiler source map](docs/ai/COMPILER.md) · [Verification](docs/ai/VERIFICATION.md)

For an AI writing application code, the language guide gives runnable syntax, scope and numeric rules, and examples of backend-specific features. [Writing Lumen](docs/ai/WRITING_LUMEN.md)

Lumen v0.87.0 is by James Phifer (`JamesKnight0001`) and uses the MIT license. [License](LICENSE)
