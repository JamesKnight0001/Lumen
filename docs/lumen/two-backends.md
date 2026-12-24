# The interpreter and native backends

Use `lumen run` (register bytecode VM) or `lumen run --interp` (tree-walking interpreter) while writing a program. For native executables, libraries, or WASM, use `lumen build`. All four execution engines consume the same front end and share the language’s rules for integer semantics, closure capture, algebraic enums, traits, and map insertion order.

| Execution path | How it runs | What you can inspect |
|---|---|---|
| `lumen run app.lm` | Register-based bytecode VM, the default. VM errors are strict unless `--allow-fallback` is passed. | Bytecode execution of functions, loops, collections, closures, and typed C calls. |
| `lumen run --interp app.lm` | Rust walks the processed syntax tree (`--interp` or `LUMEN_VM=0`). | `lumen ast app.lm` displays that tree. |
| `lumen build app.lm --backend llvm -o app` | Clang compiles textual LLVM IR and links (using cached runtime `lumen_rt.o`/`.bc` under `%LOCALAPPDATA%\Lumen\cache\rt` / `${XDG_CACHE_HOME:-~/.cache}/lumen/cache/rt`; override with `LUMEN_NO_RT_CACHE=1`). Default native backend on Linux; supports `-g`, `-O0..O3`, `--lto`, `--native`, `--fast-math`, `--asan`/`--ubsan`/`--tsan`, `--pgo-gen`/`--pgo-use`, and `--target <triple>`. | `app.ll` (`lumen emit --backend llvm app.lm`) |
| `lumen build app.lm --backend asm -o app.exe` | MinGW GCC assembles the generated x86-64 source and links it with the C runtime (Windows x86-64 only). | `app.s` (`lumen emit app.lm`) |
| `lumen build app.lm --windows-gui -o app.exe` (Windows desktop) | Either backend links the executable for the Windows GUI subsystem, so a desktop app opens no console window. Other targets ignore the flag. | `app.exe` |

Automatic selection prefers LLVM when Clang (and LLD on Windows) are detected. On Linux and macOS, `--backend llvm` is the default native backend and requires only `clang`. Run `lumen doctor --json` to see which tools the CLI found. [Toolchain discovery](toolchain.md)

## Which path supports a feature?

| Feature | Interpreter (`--interp`) | Bytecode VM (default for `run`) | Hosted LLVM | Hosted assembly |
|---|---|---|---|---|
| Lists, maps, structs, enums, traits, closures, `match` and `try`/`catch` | Yes | Yes | Yes | Yes |
| C-layout struct access and typed pointers | Yes | Yes: `*p`, `*p = v`, `p.field` and `p[i]` through a declared `*T` or `repr(C)` type, read and written in place | Yes | Yes |
| Direct C/DLL calls (extern C) | Typed scalar/pointer calls, up to 16 words; by-value structs and `...` are rejected before load | Same shared descriptor and validation; strict by default | Typed native calls, including their existing aggregate and variadic features | Up to 16 arguments |
| Dynamic `cffi` loading and raw calls | Generational library/symbol tokens; stale handles rejected; `call_raw` takes an integer/pointer list and rejects float values | Same | Native runtime API | Native runtime API |
| `cffi.last_error`, UTF-16 buffers, typed cbuf helpers | Supported | Supported | Existing runtime surface where provided | Existing runtime surface where provided |
| OS threads (`thread.spawn`) | `lumen run` builds and runs the program natively | `lumen run` builds and runs the program natively | Yes | Yes |
| `static` declarations (module-level state) | Yes | Yes | Yes | Yes, except C pointers, arrays and linker attributes |
| `&x`, `zeroed()`, inline `asm(...)` | Requires a native build | Requires a native build | Yes | No: use `--backend llvm` |
| Byte strings `b"..."`, see below | Read as a text string | Read as a text string | A `*u8` pointer | No: use `--backend llvm` |
| Native callback pointers from cffi.callback | Tested on Windows and Linux. Any mix of integer, boolean, and pointer words (up to 8), with integer, boolean, pointer, or void result | Same implementation | Existing native runtime callback pool | Existing native runtime callback pool |
| Build a DLL/`.so`/`.dylib`, static archive, object, or WASM | Requires a native build | Requires a native build | Yes | Yes (x86-64) |
| Debug info (`-g`) & sanitizers (`--asan`/`--ubsan`/`--tsan`) | Source errors | Source errors | Yes, with a `.pdb` on Windows. [Debug a program](running.md#debug-a-program) | Assembly only |
| Embed a Windows executable icon with `--icon` | Applies to executable builds | Applies to executable builds | Yes | Yes |

A byte string is meant for low-level code: `b"..."` is a `*u8` pointer to the bytes, followed by a zero byte. Use it only where a `*u8` is expected, such as an argument of a C function. The engines do not yet agree on other uses: the interpreter and the VM treat it as a text string, so they can print, index and loop over it, and a program built with LLVM cannot.

Freestanding builds use a separate LLVM generator targeting `i686-unknown-none`, `x86_64-unknown-none`, `aarch64-unknown-none`, `riscv64-unknown-none`, `x86_64-pc-windows-msvc` (`DriverEntry`), and `x86_64-unknown-uefi` (`efi_main`). [Freestanding targets](drivers-and-kernels.md)

Callbacks are tested on x86-64 Windows and Linux. Interpreted callbacks reject floating-point signatures and worker-thread dispatch. Callback errors and panics return zero and are available from cffi.callback_error(); an unconsumed error clears at the next outermost native call. cffi.callback_stats reports activity and rejected-call details. Interpreted callback addresses are quarantined after release and never reused, with a 64-registration lifetime limit per arity and return class. Native FFI declarations must match the actual C prototype or can corrupt memory or crash the process. Disconnect native registrations before cffi.callback_free. See [FFI decisions and gate status](interpreter-ffi-implementation.md) and [native desktop applications](desktop-ui.md).

## Compare the same program

The Dodge replay fixture uses fixed seeds and inputs. From the repository root, run it with each engine. Each prints the same player positions, obstacle lists and scores. [Replay fixture](../../examples/dodge/replay_fixture.lm)

```powershell
lumen run examples/dodge/replay_fixture.lm
lumen build examples/dodge/replay_fixture.lm --backend llvm -o replay-llvm.exe
.\replay-llvm.exe
lumen build examples/dodge/replay_fixture.lm --backend asm -o replay-asm.exe
.\replay-asm.exe
```

For the compiler’s unit and integration tests, run `cargo test --manifest-path compiler/Cargo.toml` from the repository root. When comparing your own programs, use fixed input and account for clocks, randomness and OS calls. Native faults also have different diagnostic traces. [Diagnostics](diagnostics.md)
