# The interpreter and native backends

On x86-64 GNU/Linux, hosted executables use the LLVM backend and System V AMD64 ABI. The assembly backend shown below emits the Windows ABI and remains available only on Windows. Linux hosted library and object outputs are disabled until their public C ABI is verified. [Linux installation and platform support](../../README-linux.md)

Use `lumen run` while writing a program. For hosted x86-64 Linux and Windows executables, use `lumen build`. The interpreter and native backends consume the same front end. They share the language’s rules for core operations such as integer wrapping, closure capture and map insertion order.

| Execution path | How it runs | What you can inspect |
|---|---|---|
| `lumen run app.lm` | Rust walks the processed syntax tree. | `lumen ast app.lm` displays that tree. |
| `lumen build app.lm --backend llvm -o app` (Linux) | Clang compiles textual LLVM IR and links with LLD using the System V AMD64 ABI. The runtime cache uses `$XDG_CACHE_HOME/lumen/rt` or `$HOME/.cache/lumen/rt`; override with `LUMEN_NO_RT_CACHE=1`. | `app.ll` |
| `lumen build app.lm --backend llvm --windows-gui -o app.exe` (Windows desktop) | Clang compiles textual LLVM IR and links with LLD using the Windows runtime cache; `--windows-gui` selects the GUI subsystem. Override the cache with `LUMEN_NO_RT_CACHE=1`. Supports `--lto`, `--native`, `--fast-math`, `--pgo-gen`, and `--pgo-use`. | `app.ll` |
| `lumen build app.lm --backend asm --windows-gui -o app.exe` | MinGW GCC assembles the generated x86-64 source and links it with the C runtime; `--windows-gui` selects the GUI subsystem. | `app.s` |

Automatic selection prefers LLVM when Clang and LLD are both detected. The assembly backend uses GCC. Run `lumen doctor --json` to see which tools the CLI found. [Toolchain discovery](toolchain.md)

## Which path supports a feature?

| Feature | Interpreter | Hosted LLVM | Hosted assembly |
|---|---|---|---|
| Lists, maps, structs, enums, closures, `match` and `try`/`catch` | Yes | Yes | Yes |
| C-layout struct access and typed pointers | Yes, through the interpreter’s C-layout resolver | Yes | Yes |
| Typed C calls on Linux | Scalar and pointer arguments/returns through libffi | Scalar and pointer extern calls | Not available |
| Direct Windows DLL calls | Up to 16 arguments | Typed native calls | Up to 16 arguments |
| Native callback pointers from `cffi.callback` | Requires a native build | Yes | Yes |
| Build a DLL, archive or relocatable object | Requires a native build | Yes | Yes |
| Embed a Windows executable icon with `--icon` | Applies to executable builds | Use the assembly backend for this option | Yes, with `windres` |

Freestanding builds use a separate LLVM generator for a limited language subset. It targets i686 ELF or a Windows x64 native-subsystem image with a `DriverEntry` symbol. [Freestanding targets](drivers-and-kernels.md)

Native callbacks catch Lumen errors at the callback boundary and expose the first pending message through `cffi.callback_error()`. The callback pool is still manually managed, so native registrations must be disconnected before `callback_free`. See [native desktop applications](desktop-ui.md) for the GTK4 and Win32 spike status.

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
