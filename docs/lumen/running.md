# Running and building a program

## Install the compiler on Windows

The graphical installer places Lumen under `%LOCALAPPDATA%\Lumen`. Open a new PowerShell window after installation and check which compiler is running. [Lumen Installer](https://github.com/JamesKnight0001/Lumen_installer)

```powershell
Get-Command lumen
lumen version
lumen doctor
```

`lumen version --build` also prints a number that is the same for the same compiler sources. The editor uses it to tell you when the installed `lumen` is not the compiler that finds the errors in the editor.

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
lumen run --interp examples/01_hello.lm
lumen -c 'let double = fn(x) = x * 2; print(double(21))'
lumen run examples/project/main.lm
```

The snippet prints `42`. Words after the file name are arguments of the program, except the flags of `lumen run`; after `--`, `lumen run` reads no flag, so `lumen run app.lm -- --vm` passes `--` and `--vm` to the program. `lumen run` executes with the register bytecode VM by default. Pass `--interp` (or set `LUMEN_VM=0`) to select the tree-walking interpreter. VM selection is strict: unsupported constructs produce an error before the program runs, unless nothing in the program calls the function that has them. Add `--allow-fallback` to let an unsupported VM program run in the interpreter instead; the diagnostic names the fallback reason. `LUMEN_VM_STRICT=1` remains an explicit strict setting. Typed extern calls, dynamic library access and shared FFI helpers are supported by both engines on x86-64 Linux and Windows; so are callbacks. FFI declarations must match the actual native ABI or can corrupt memory or crash the process; disconnect native registrations before calling `cffi.callback_free`. A program that imports `thread` and calls `spawn` runs as a temporary native build instead, because OS threads need the native runtime; it receives the arguments after the source file. That build behaves as if it were the `lumen run` process: Ctrl+C and signals reach the program once, its exit code is the exit code of `lumen run`, and ending `lumen run` ends the program. On Windows the program is a child process that the system ends together with `lumen run`. On Linux and macOS it takes the place of the `lumen run` process. Programs that it starts itself and leaves running go on. `LUMEN_VM_DUMP=1` prints each function's VM bytecode to stderr before the program runs, which shows, for example, whether the optimizer inlined a call. `-e` is an alias for `-c`. Give `run` or `build` the project entry file and the compiler follows its imports. A file can contain top-level statements, a `main` function, or both. [Imports](../syntax/imports.md)

If the reader of the output is gone, as `head` is after its last line in
`lumen run big.lm | head -1`, the program ends without a message and with exit
code 141, in `lumen run` and in a build. `defer` blocks do not run then.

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
| `--kind cdylib`, `--kind staticlib`, `--kind obj` | Build a shared library (DLL/`.so`/`.dylib`), static archive or relocatable object from typed exports. [C libraries](dlls.md) |
| `--kind freestanding --target …` | Select a bare-metal or driver target (`i686-unknown-none`, `x86_64-unknown-none`, `aarch64-unknown-none`, `riscv64-unknown-none`, `x86_64-pc-windows-msvc`, `x86_64-unknown-uefi`). [Targets and entry points](drivers-and-kernels.md) |
| `--target <triple>` | Target hosted Linux, macOS, Windows, or Emscripten WASM (`--target wasm32-unknown-emscripten` emits `.html`/`.js`/`.wasm`). |
| `-g`, `--debug` | Add what a debugger needs: files, lines, function names and variables. Without an `-O` flag the code is not optimized. [Debug a program](#debug-a-program) |
| `--release`, `-O0`..`-O3` | Control Clang/GCC optimization level (`--release` selects `-O3`). |
| `--asan`, `--ubsan`, `--tsan` | Link Clang Address, UndefinedBehavior, or Thread Sanitizer into native executables. |
| `--no-cache` | Bypass the incremental `.lumen_cache/<hash>.o` object cache. |
| `-L dir`, `-l lib` | Pass native library search directories and libraries to the linker. |
| `--icon image.ico` | Give a Windows executable an icon from an `.ico` or `.png` file, up to 256x256. No resource compiler is needed. |
| `--windows-gui` | Use the Windows GUI subsystem for a Windows executable so desktop apps do not open a console window. |
| `--native` | Enable `-march=native` on native builds (equivalent to `LUMEN_MARCH=native`). |
| `--message-format json` | Emit structured JSON diagnostics with `E0001`–`E0006` error codes, lines, and columns. `column` and `end_column` count characters from 1, the second one stands after the last character, and both are `null` when the compiler knows only the line. `file` names the file that holds the error, which is an imported module's path (relative to the working directory) when the error is inside one. Type errors use code `E0004` and kind `type`. |
| `--repro` | Write a JSON build report next to the output. [Build reports](toolchain.md) |

The hosted LLVM executable build passes `-O3` to Clang by default, configurable with `LUMEN_LLVM_OPT`. The hosted assembly executable build passes `-O3 -flto=auto` to GCC by default (link-time optimization in parallel jobs), configurable with `LUMEN_CC_OPT`. Set `LUMEN_NO_OPT=1` to disable the shared AST optimizer when comparing behavior. [Performance](performance.md)

A program with more than 4 MB of LLVM IR, about 25,000 lines of Lumen, is compiled in parts on all processor cores. The parts are cached in `.lumen_cache` in the current directory, so the next build compiles only the parts that changed. `--no-cache`, `--lto`, sanitizers and profiles compile the program as one part. Set `LUMEN_LLVM_UNITS` to a number from 1 to 64 to choose how many parts there are; `1` can give slightly faster programs and slower builds.

### Debug a program

Build with the LLVM backend and `-g`:

```powershell
lumen build --backend llvm -g main.lm -o main.exe
```

On Windows this also writes `main.pdb`. Keep it next to the program. WinDbg and Visual Studio then show the `.lm` files, stop at their lines and step through them. Functions have their names from the source, such as `area` or `Box.grow`; the top level of the file is `main`. The program itself has the same data as DWARF, which gdb and lldb read.

```text
windbg main.exe
bp `main!shapes.lm:12`     stop at a line, also of an imported file
g                          run
k                          the calls that led here
p                          next line
dv                         the variables of the function
dx boxes                   one variable with its content
```

The `.pdb` file also tells the debugger how to show Lumen values: `sum = 70`, `label = "total"`, `boxes = list of 2`. `dx` opens lists, maps and structs. A variable shows `0.000000` until the program has given it a value. gdb and lldb show such a value as one 64-bit number.

`-g -O2` keeps the lines in optimized code, but variables can be missing and steps jump. A program that is built with `-g` does the same as one that is not, only slower.

`-g` works for drivers, UEFI programs and kernels too. [Find the line of a fault](drivers-and-kernels.md#find-the-line-of-a-fault)

### Pack files into the program

`fs.embed_text("file")` and `fs.embed_bytes("file")` read a file while compiling and put its content in the program. The finished executable does not need the file, so templates, SQL, shaders, images and sounds can ship inside one binary. The path starts at the folder of the source file that names it, in imported modules too.

```lumen,file: greeting.txt
Hello from a packed file
```

```lumen
import fs

let greeting = fs.embed_text("greeting.txt")
print(greeting.trim())           # Hello from a packed file
let raw = fs.embed_bytes("greeting.txt")
print(raw[0], raw[1])            # 72 101
```

`embed_text` gives a string and the file must be UTF-8. `embed_bytes` gives the same list of numbers as `fs.read_bytes`, for any file. Its content takes a third more space in the program than on disk, and each byte becomes a list element when the call runs, so call it once and keep the result.

The path has to be a string literal, because the file is read before the program runs:

```lumen,error
import fs

let name = "greeting.txt"
print(fs.embed_text(name))
# error: it takes one string literal
```

Use `fs.read_text` or `fs.read_bytes` for a path known only at run time. An application icon is separate: pass `--icon image.png` to `lumen build`.

## The REPL

Start `lumen repl` for a prompt that remembers variables, function definitions and imports. An expression prints its value. Closures can use variables from earlier submissions.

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

A line ending in `:` starts a multiline submission. Enter a blank line to evaluate the block. Type `:help` for prompt commands or `:quit` to exit.

A program means the same in the prompt and in a file: constants keep their value, a variable with a declared type keeps the type, and an input with an error changes nothing. These things differ, because the prompt runs each input before it knows the next one:

- A name can get a new meaning at any time. A new function, type or `let` replaces the old one, also in functions that use it.
- A function may name another one that you enter later, but its types must exist already.
- An `if` on one line is complete, so write its `else` in a block. The same goes for a line that continues with `.` on the next one.

## Inspect a program

| Command | Output |
|---|---|
| `lumen check file.lm` | Runs both hosted code generators without writing an artifact, and [warns](diagnostics.md#warnings) of names that look misspelled. With `--kind freestanding`, checks the selected freestanding target instead. |
| `lumen emit file.lm --backend llvm` | Prints hosted LLVM IR (`--kind cdylib` adds the exported C functions, `--kind freestanding --target ...` prints freestanding LLVM IR). |
| `lumen tokens file.lm` | Prints lexical tokens for the file. |
| `lumen ast file.lm` | Prints the processed program, after front-end passes such as import resolution and closure lifting. |
| `lumen decls file.lm` | Parses one file and prints declaration spans as TSV, before resolving imports. |
| `lumen fmt [paths...] [--check\|--stdin]` | Formats `.lm` sources with `.lumenfmt.toml` config support, preserving comments and raw/f-strings. |
| `lumen doc [path] [-o dir] [--format md\|html] [--pub-only]` | Extracts API signatures (`trait`, `enum`, `struct`, `impl`, `extern`) and doc comments into Markdown or searchable HTML. |
| `lumen test [path] [--filter name] [--ignored] [--all-backends] [--format text\|json\|junit]` | Discovers `@test` functions (`@ignore`, `@should_panic`, `assert_eq`) and runs them in parallel; `--jobs N` sets the worker count. Each file starts with no objects left by an earlier file, so `gc.live()` checks do not depend on file order. |
| `lumen bench [path]` | Runs `@bench` microbenchmarks with warmup, iteration counts, and `ns/iter` stats. |
| `lumen cov <file.lm> [--format text\|json]` | Measures executed source line coverage in the interpreter. |
| `lumen lint [path] [--format text\|json]` | Runs static lint checks (unused locals, names that look misspelled, unmutated `mut`, shadowing, missing export types). |
| `lumen watch <file.lm> [-- cmd]` | Watches `.lm` files and re-runs `check`, `test`, or a command on save. |
| `lumen clean` | Removes cached `.lumen_cache` and temporary build artifacts. |
| `lumen bindgen <hdr.h> [-o out.lm] [--lib <n>] [--prefix <p>]` | Generates Lumen `repr(C)` structs, constants, and `extern "C"` declarations from a C header. |
| `lumen doctor --json` | Prints machine-readable tool paths (Clang, LLD, GCC, `llvm-rc`), versions, and target readiness. |

`decls` returns `kind`, `name`, `line`, `col`, `end_col` and `parent`. Lines and columns start at one and `end_col` is exclusive. A field or method names its enclosing struct and a parameter names its function. The REPL (`lumen repl`) also supports persistent history (`~/.lumen_history`), Tab completion, and `:clear` / `:reset` / `:type` commands.

## Projects, packages and updates

`lumen new myproject` creates a directory containing `main.lm`, `README.md` and `.gitignore`. Use `lumen init` in an empty directory to write those files there. `lumen install` restores manifest dependencies (`--locked` / `--offline`), `lumen add` / `lumen remove` manage dependencies, `lumen tree` / `lumen outdated` / `lumen audit` inspect dependency graphs and lockfile `tree_sha256` integrity, `lumen publish` packages for distribution, `lumen upgrade` checks release `SHA256SUMS`, and `lumen venv <dir>` creates an isolated package environment. [Packages and environments](../syntax/imports.md)

For the experimental Linux GTK4 and Windows Win32 desktop starter, run `lumen new --template desktop myproject`, or `lumen new --template desktop .` in an empty directory. Existing projects are not overwritten. See the [native desktop guide](desktop-ui.md) for build requirements, supported APIs, and platform limits.

`lumen update` obtains its download source from `LUMEN_UPDATE_URL`, which takes a GitHub release repository or a direct compiler URL. `LUMEN_UPDATE_SHA256` pins the expected digest. `LUMEN_UPDATE_SMOKE=1` also runs a version check on the staged executable before replacement. The previous compiler is retained as `lumen.old.exe`. [Toolchains and integrity](toolchain.md)
