# The interpreter and native backends

Use `lumen run` while writing a program. For a hosted Windows x86-64 executable, use `lumen build`. The interpreter and both native backends consume the same front end. They share the language’s rules for core operations such as integer wrapping, closure capture and map insertion order.

| Execution path | How it runs | What you can inspect |
|---|---|---|
| `lumen run app.lm` | Rust walks the processed syntax tree. | `lumen ast app.lm` displays that tree. |
| `lumen build app.lm --backend llvm -o app.exe` | Clang compiles textual LLVM IR and links with LLD (using cached runtime `lumen_rt.o`/`.bc` under `%LOCALAPPDATA%\Lumen\cache\rt`; override with `LUMEN_NO_RT_CACHE=1`). Supports `--lto`, `--native`, `--fast-math`, `--pgo-gen`, and `--pgo-use`. | `app.ll` |
| `lumen build app.lm --backend asm -o app.exe` | MinGW GCC assembles the generated x86-64 source and links it with the C runtime. | `app.s` |

Automatic selection prefers LLVM when Clang and LLD are both detected. The assembly backend uses GCC. Run `lumen doctor --json` to see which tools the CLI found. [Toolchain discovery](toolchain.md)

## Which path supports a feature?

| Feature | Interpreter | Hosted LLVM | Hosted assembly |
|---|---|---|---|
| Lists, maps, structs, enums, closures, `match` and `try`/`catch` | Yes | Yes | Yes |
| C-layout struct access and typed pointers | Yes, through the interpreter’s C-layout resolver | Yes | Yes |
| Direct Windows DLL calls | Up to four arguments | Typed native calls | Up to 16 arguments |
| Native callback pointers from `cffi.callback` | Requires a native build | Yes | Yes |
| Build a DLL, archive or relocatable object | Requires a native build | Yes | Yes |
| Embed a Windows executable icon with `--icon` | Applies to executable builds | Use the assembly backend for this option | Yes, with `windres` |

Freestanding builds use a separate LLVM generator for a limited language subset. It targets i686 ELF or a Windows x64 native-subsystem image with a `DriverEntry` symbol. [Freestanding targets](drivers-and-kernels.md)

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
