# The interpreter and native backends

Use `lumen run` (tree-walking interpreter) or `lumen run --vm` (register bytecode VM) while writing a program. For native executables, libraries, or WASM, use `lumen build`. All four execution engines consume the same front end and share the language’s rules for integer semantics, closure capture, algebraic enums, traits, and map insertion order.

| Execution path | How it runs | What you can inspect |
|---|---|---|
| `lumen run app.lm` | Rust walks the processed syntax tree. | `lumen ast app.lm` displays that tree. |
| `lumen run --vm app.lm` | Register-based bytecode VM (`--vm` or `LUMEN_VM=1`). | Bytecode execution of functions, loops, collections, and closures. |
| `lumen build app.lm --backend llvm -o app` | Clang compiles textual LLVM IR and links (using cached runtime `lumen_rt.o`/`.bc` under `%LOCALAPPDATA%\Lumen\cache\rt` / `${XDG_CACHE_HOME:-~/.cache}/lumen/cache/rt`; override with `LUMEN_NO_RT_CACHE=1`). Default native backend on Linux; supports `-g`, `-O0..O3`, `--lto`, `--native`, `--fast-math`, `--asan`/`--ubsan`/`--tsan`, `--pgo-gen`/`--pgo-use`, and `--target <triple>`. | `app.ll` (`lumen emit --backend llvm app.lm`) |
| `lumen build app.lm --backend asm -o app.exe` | MinGW GCC assembles the generated x86-64 source and links it with the C runtime (Windows x86-64 only). | `app.s` (`lumen emit app.lm`) |
| `lumen build app.lm --windows-gui -o app.exe` (Windows desktop) | Either backend links the executable for the Windows GUI subsystem, so a desktop app opens no console window. Other targets ignore the flag. | `app.exe` |

Automatic selection prefers LLVM when Clang (and LLD on Windows) are detected. On Linux and macOS, `--backend llvm` is the default native backend and requires only `clang`. Run `lumen doctor --json` to see which tools the CLI found. [Toolchain discovery](toolchain.md)

## Which path supports a feature?

| Feature | Interpreter | Bytecode VM (`--vm`) | Hosted LLVM | Hosted assembly |
|---|---|---|---|---|
| Lists, maps, structs, enums, traits, closures, `match` and `try`/`catch` | Yes | Yes | Yes | Yes |
| C-layout struct access and typed pointers | Yes | Auto-delegates low-level constructs unless `LUMEN_VM_STRICT=1` | Yes | Yes |
| Direct C/DLL calls (`extern "C"`) | Up to four arguments | Auto-delegates unless `LUMEN_VM_STRICT=1` | Typed native calls | Up to 16 arguments |
| Native callback pointers from `cffi.callback` | Requires a native build | Requires a native build | Yes | Yes |
| Build a DLL/`.so`/`.dylib`, static archive, object, or WASM | Requires a native build | Requires a native build | Yes | Yes (x86-64) |
| Debug info (`-g`) & sanitizers (`--asan`/`--ubsan`/`--tsan`) | Source errors | Source errors | Yes (DWARF / CodeView) | Basic |
| Embed a Windows executable icon with `--icon` | Applies to executable builds | Applies to executable builds | Yes, with `llvm-rc` or `windres` | Yes, with `windres` |

Freestanding builds use a separate LLVM generator targeting `i686-unknown-none`, `x86_64-unknown-none`, `aarch64-unknown-none`, `riscv64-unknown-none`, `x86_64-pc-windows-msvc` (`DriverEntry`), and `x86_64-unknown-uefi` (`efi_main`). [Freestanding targets](drivers-and-kernels.md)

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
