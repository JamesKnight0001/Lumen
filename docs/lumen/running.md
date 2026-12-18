# Running and building a program

## Install and build on Linux

The x86-64 GNU/Linux release is a versioned archive with user-local install and uninstall scripts. Follow the [Linux installation guide](../../README-linux.md). For a source checkout, install Rust, Clang, LLD, libffi and C runtime development files, and curl, then build and run the interpreter:

    cargo build --release --manifest-path compiler/Cargo.toml
    ./compiler/target/release/lumen run examples/01_hello.lm
    ./compiler/target/release/lumen doctor

Build a hosted Linux executable with LLVM. Linux output has no executable suffix by default:

    ./compiler/target/release/lumen build examples/01_hello.lm -o hello
    ./hello

Linux native builds require Clang and LLD. GCC is optional because the Windows x64 assembly backend is unavailable on Linux. The hosted target defaults to x86_64-unknown-linux-gnu; library and object outputs remain Windows-only. [Linux toolchain details](toolchain.md)

## Install the compiler on Windows

The graphical installer places Lumen under `%LOCALAPPDATA%\Lumen`. Open a new PowerShell window after installation and check which compiler is running. [Lumen Installer](https://github.com/JamesKnight0001/Lumen_installer)

```powershell
Get-Command lumen
lumen version
lumen doctor
```

To build the compiler from a source checkout, run these commands at the repository root with Rust and Cargo installed. This uses the new binary directly, even if a different version of `lumen` is on `PATH`.

```powershell
cargo build --release --manifest-path compiler/Cargo.toml
.\compiler\target\release\lumen.exe run examples/01_hello.lm
```

The example prints `Hello from Lumen!`. The interpreter needs the `lumen` binary. Native builds also need a linker and a compatible Windows toolchain. [Toolchain discovery](toolchain.md)

## Run a file, a snippet or a project

The following examples use `lumen` from `PATH` and the repository root as their working directory.

```powershell
lumen run examples/01_hello.lm
lumen run --vm examples/01_hello.lm
lumen -c 'let double = fn(x) = x * 2; print(double(21))'
lumen run examples/project/main.lm
```

The snippet prints `42`. Pass `--vm` (or set `LUMEN_VM=1`) to execute via the faster register bytecode VM (`LUMEN_VM_STRICT=1` disables automatic fallback to the tree-walking interpreter for low-level pointer/extern constructs). `-e` is an alias for `-c`. Give `run` or `build` the project entry file and the compiler follows its imports. A file can contain top-level statements, a `main` function, or both. [Imports](../syntax/imports.md)

## Build a Windows executable

```powershell
lumen build examples/01_hello.lm -o hello.exe
.\hello.exe
```

Without `-o`, the output uses the input file’s stem in the **current working directory**. For example, `lumen build examples/01_hello.lm` produces `.\01_hello.exe`. The LLVM backend leaves a `.ll` file beside the executable. The assembly backend leaves a `.s` file. The executable contains the hosted runtime and can run without an installed Lumen compiler. Programs that call external DLLs still need those DLLs at runtime.

Lumen chooses LLVM when it detects both Clang and an LLVM linker. Otherwise it selects the assembly backend and MinGW GCC. To select one explicitly, use `--backend llvm` or `--backend asm`. The environment variable `LUMEN_BACKEND` sets the default choice for a shell. [Backend differences](two-backends.md)

### Build flags

| Option | When to use it |
|---|---|
| `-o path` | Choose the artifact’s name and directory. Use an existing output directory. |
| `--kind exe` | Build a hosted executable. This is the default. |
| `--kind cdylib`, `--kind staticlib`, `--kind obj` | Build a Windows DLL, static archive or relocatable object from typed exports. [C libraries](dlls.md) |
| `--kind freestanding --target …` | Select the i686 Multiboot ELF or x86-64 Windows driver image generator. [Targets and entry points](drivers-and-kernels.md) |
| `--icon image.ico` | Embed a Windows icon in an assembly-backend executable with `windres`. The CLI also accepts a PNG and wraps it in an ICO container. |
| `--windows-gui` | Use the Windows GUI subsystem for a Windows executable so desktop apps do not open a console window. |
| `--native` | Add `-march=native` to the GCC step for an assembly-backend executable or DLL. Equivalent to `LUMEN_MARCH=native` there. |
| `--repro` | Write a JSON report next to the output. [Build reports](toolchain.md) |

The hosted LLVM executable build passes `-O3` to Clang by default, configurable with `LUMEN_LLVM_OPT`. The hosted assembly executable build passes `-O3 -flto` to GCC by default, configurable with `LUMEN_CC_OPT`. Set `LUMEN_NO_OPT=1` to disable the shared AST optimizer when comparing behavior. [Performance](performance.md)

## The REPL

Start `lumen repl` for a prompt that remembers variables and function definitions. An expression prints its value. Closures can use variables from earlier submissions.

```text
lumen> let x = 5
lumen> x * x
25
lumen> let add_x = fn(n) = n + x
lumen> x = 8
lumen> add_x(2)
10
lumen> fn dbl(n):
  ...     return n * 2
  ...
lumen> dbl(21)
42
```

A line ending in `:` starts a multiline submission. Enter a blank line to evaluate the block. Type `:help` for prompt commands or `:quit` to exit. Run a file with `lumen run` when it needs the full file pipeline, including import resolution and compile-time constant expansion.

## Inspect a program

| Command | Output |
|---|---|
| `lumen check file.lm` | Runs both hosted code generators without writing an artifact. With `--kind freestanding`, checks the selected freestanding target instead. |
| `lumen emit file.lm` | Prints hosted x86-64 assembly. To inspect hosted LLVM IR, use `build --backend llvm` and open the generated `.ll` file. |
| `lumen emit file.lm --kind freestanding --target i686-unknown-none` | Prints the target’s freestanding LLVM IR. |
| `lumen tokens file.lm` | Prints lexical tokens for the file. |
| `lumen ast file.lm` | Prints the processed program, after front-end passes such as import resolution and closure lifting. |
| `lumen decls file.lm` | Parses one file and prints declaration spans as TSV, before resolving imports. |
| `lumen fmt [paths...] [--check]` | Formats `.lm` sources cleanly with 4-space indentation, preserving comments and raw/f-strings. |
| `lumen doc [path] [-o dir] [--format md\|html]` | Extracts API signatures and `#` doc comments into Markdown or searchable dark-mode HTML. |
| `lumen bindgen <hdr.h> [-o out.lm] [--lib <n>] [--prefix <p>]` | Generates Lumen `repr(C)` structs, constants, and `extern "C"` declarations from a C header. |
| `lumen doctor --json` | Prints machine-readable tool paths, versions, backend selection and GCC readiness. |

`decls` returns `kind`, `name`, `line`, `col`, `end_col` and `parent`. Lines and columns start at one and `end_col` is exclusive. A field or method names its enclosing struct and a parameter names its function.

## Projects, packages and updates

`lumen new myproject` creates a directory containing `main.lm`, `README.md` and `.gitignore`. Use `lumen init` in an empty directory to write those files there. `lumen install` installs manifest dependencies, and `lumen install <package-or-URL>` installs an individual package. `lumen venv <dir>` creates an isolated package environment. [Packages and environments](../syntax/imports.md)

For the experimental Linux GTK4 and Windows Win32 desktop starter, run `lumen new --template desktop myproject`, or `lumen new --template desktop .` in an empty directory. Existing projects are not overwritten. See the [native desktop guide](desktop-ui.md) for build requirements, supported APIs, and platform limits.

`lumen update` obtains its download source from `LUMEN_UPDATE_URL`, which takes a GitHub release repository or a direct compiler URL. `LUMEN_UPDATE_SHA256` pins the expected digest. `LUMEN_UPDATE_SMOKE=1` also runs a version check on the staged executable before replacement. The previous compiler is retained as `lumen.old.exe`. [Toolchains and integrity](toolchain.md)
