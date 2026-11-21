# The Two Native Backends (and the Byte-Identical Contract)

Every hosted Lumen program can run through three execution engines:

1. **The interpreter** (`lumen run`): walks the AST directly for instant feedback.
2. **The LLVM backend** (`lumen build`, default): lowers the AST to textual LLVM IR (`.ll`) with unboxed `i64`/`i48`/`double` fast paths, zero-call `repr(C)` GEP pointer accesses, and `gc "lumen"`, compiled and linked via `clang` + `ld.lld` / `lld-link`.
3. **The x86-64 assembly backend** (`lumen build --backend asm`): emits hand-written Intel-syntax x86-64 assembly, assembled and linked via MinGW `gcc`.

All three engines follow one ironclad rule:

> **For any deterministic program, `lumen run`, `lumen build` (LLVM), and `lumen build --backend asm` must print byte-for-byte identical output.**

## Support Matrix (v0.79.0)

| Feature | Interpreter (`lumen run`) | LLVM Backend (Default) | x86-64 ASM Backend (`--backend asm`) |
|---|---|---|---|
| Full core language (`fn`, closures, structs, enums, `match`, `try`/`catch`) | Yes | Yes | Yes |
| Systems & memory (`const`, bitwise, `repr(C, packed)`, `[T; N]`, `*T`, `sizeof`/`alignof`/`offsetof`, `mem.*`) | Yes | Yes (zero-call GEP + inline load/store) | Yes |
| Volatile MMIO fields (`volatile field: T`, `mem.vread_*`/`vwrite_*`) | Yes | Yes (`load/store volatile`) | Yes (uncached direct load/store) |
| C FFI (`extern "C"` / `extern "system"`, `cffi.*`) | Yes (up to 4 args; no OS callbacks) | **Yes** (native LLVM `declare`/`call`, up to 16 args + callbacks) | **Yes** (up to 16 args + callbacks) |
| DLL / Staticlib / Object exports (`--kind cdylib\|staticlib\|obj`, C ABI v2) | - | **Yes** | **Yes** |
| Freestanding x86 Multiboot ELF Kernel (`--kind freestanding --target i686-unknown-none`, `io.*`, `cpu.*`) | - | **Yes** (`clang` + `ld.lld`) | - |
| Freestanding Windows Native Kernel Driver (`--kind freestanding --target x86_64-pc-windows-msvc`, `.sys`) | - | **Yes** (`clang` + `lld-link /DRIVER /SUBSYSTEM:NATIVE`) | - |
| Windows icon resource (`--icon`) | - | Yes | Yes |

Both native backends now support `extern "C"` / `extern "system"` FFI directly; `lumen build` never needs to fall back to `asm` for FFI programs when `clang` + `lld` are installed.
