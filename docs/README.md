# Lumen Documentation

Welcome to the Lumen v0.79.0 documentation.

### [`lumen/`](lumen/): How the Language Works
Architecture, execution model, memory management, performance optimizations, C FFI, DLL generation, and freestanding kernel/driver targets:

- [What Lumen is](lumen/overview.md)
- [Running and building a program](lumen/running.md)
- [The two backends (and the byte-identical contract)](lumen/two-backends.md)
- [How memory works](lumen/memory.md)
- [How it runs fast](lumen/performance.md)
- [Calling C libraries and DLLs (FFI)](lumen/ffi.md)
- [Building and calling a Windows DLL (C ABI v2)](lumen/dlls.md)
- [Bare-metal kernels and Windows `.sys` kernel drivers](lumen/drivers-and-kernels.md)
- [Diagnostics and stack traces](lumen/diagnostics.md)
- [Toolchains, pins, and reproducible outputs](lumen/toolchain.md)
- [Current boundaries and design trade-offs](lumen/limitations.md)

### [`syntax/`](syntax/): Language & Standard Library Reference
One page per language area with copy-pasteable examples:

- [The basics: layout, comments, `main`](syntax/basics.md)
- [Values, radix literals, and bitwise operators](syntax/values.md)
- [Variables and `const` declarations](syntax/variables.md)
- [Control flow (`if`, `while`, `for`, `match`)](syntax/control-flow.md)
- [Functions, closures, and default arguments](syntax/functions.md)
- [Errors: `try` / `catch` / `raise`](syntax/errors.md)
- [Strings and f-strings](syntax/strings.md)
- [Lists and comprehensions](syntax/lists.md)
- [Maps (dictionaries)](syntax/maps.md)
- [Structs, `repr(C)`, methods, and enums](syntax/structs.md)
- [Systems programming, raw memory, and pointers (`*T`, `[T; N]`, `mem.*`)](syntax/systems-and-memory.md)
- [Imports and multi-file programs](syntax/imports.md)
- [The standard library (`math`, `os`, `rand`, `time`, `json`, `net`, `cffi`, `mem`, `io`, `cpu`)](syntax/stdlib.md)

---

Every hosted language feature runs identically under `lumen run` (interpreter), `lumen build` (LLVM default backend), and `lumen build --backend asm` (x86-64 assembly backend), verified continuously by the 3-way differential test suite (`python tests/run_tests.py`).
