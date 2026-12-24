# Lumen documentation

New to Lumen? Read [Lumen in 15 minutes](guides/lumen-in-15-minutes.md), [Coming from Python](guides/coming-from-python.md) or [Coming from C](guides/coming-from-c.md).

Start with a program you can run in both hosted modes. From the Lumen repository root, `lumen run examples/01_hello.lm` prints `Hello from Lumen!`. On Windows, `lumen build examples/01_hello.lm -o hello.exe` builds an executable that prints the same line; on Linux, `lumen build examples/01_hello.lm -o hello` builds a native ELF executable via `--backend llvm`. If you are building the compiler from source, see the project README and the Linux guide. [Build the compiler](../README.md#run-your-first-program) · [Linux guide](../README-linux.md) · [Run a program](lumen/running.md)

## Learn by running a program

| Question | Guide | Working example |
| --- | --- | --- |
| How do I write a script? | [Layout and entry points](syntax/basics.md) | [Hello world](../examples/01_hello.lm) |
| How do I pass a function or capture a variable? | [Functions and closures](syntax/functions.md) | [Callbacks and counters](../examples/08_functions.lm) |
| How do I split an application into files? | [Imports and packages](syntax/imports.md) | [Relative imports](../examples/relimports/main.lm) |
| How do I build a graphical program with a server? | [Execution modes](lumen/two-backends.md) | [Dodge game and replay service](../examples/dodge/README.md) |
| How do I build a native desktop app? | [Desktop UI design and feature status](lumen/desktop-ui.md) | [GTK4/Win32 modules, notes sample, and packaging](../examples/desktop/) |

## Language reference

- **Writing statements** — [Layout, comments, and entry points](syntax/basics.md) · [Values and operators](syntax/values.md) · [Variables, constants, and destructuring](syntax/variables.md)
- **Controlling execution** — [Branches, loops, and pattern matching](syntax/control-flow.md) · [Functions, closures, and defaults](syntax/functions.md) · [Errors and recovery](syntax/errors.md) · [Generators](syntax/generators.md) · [Async and await](syntax/async.md)
- **Working with data** — [Strings and formatting](syntax/strings.md) · [Lists and comprehensions](syntax/lists.md) · [Ordered maps](syntax/maps.md) · [Structs, methods, and enums](syntax/structs.md)
- **Organizing a program** — [Imports and packages](syntax/imports.md) · [Standard library and builtin methods](syntax/stdlib.md) · [Every library function](syntax/library.md)
- **Describing native data & compute** — [Pointers, memory, atomics, SIMD, threads, and `@gpu`](syntax/systems-and-memory.md)

## Execution and interop

- **Running and diagnosing code** — [Overview](lumen/overview.md) · [CLI commands](lumen/running.md) · [Diagnostics and stack traces](lumen/diagnostics.md)
- **Choosing a target** — [Interpreter and native backends](lumen/two-backends.md) · [Toolchain selection and reproducible builds](lumen/toolchain.md) · [Linux support](../README-linux.md) · [Current limitations](lumen/limitations.md)
- **Understanding runtime behavior** — [Memory management](lumen/memory.md) · [Performance measurements](lumen/performance.md)
- **Crossing the native boundary** — [Calling C](lumen/ffi.md) · [Exporting a Windows library](lumen/dlls.md) · [Freestanding kernels and drivers](lumen/drivers-and-kernels.md)

All programs in the repository, with what they show and where they run, are in [Examples](../examples/README.md).

## Writing examples in these pages

Every Lumen block in these pages runs in the full test gate
(`python Lumen/tests/docs/run_doc_blocks.py`), on the bytecode VM and on
LLVM. A block runs on its own and must finish without an error. A
top-level line such as `print(len("abc"))  # 3` states the output it
prints. Text after two or more spaces and a `(` is an explanation and is
not compared. A block's output is compared only when every `print` in it
has such a comment.

Some blocks cannot run on their own. Mark them after the opening
```` ``` ````:

| Fence | Meaning |
| --- | --- |
| `lumen,no-run: <reason>` | Shown but not run, such as a server that never exits. The reason is required. |
| `lumen,native` | Runs only as a native program, for code that starts threads. |
| `lumen,after-previous` | Runs after the page's previous Lumen block, for a section that uses earlier declarations. |
| `lumen,file: <name>.lm` | Saved as that file next to the page's later blocks, for multi-file examples. |
| `lumen,error` | Must fail. Its last `# error: <text>` comment must appear in the error. |

## Guides for AI agents

Use the guide that matches the task. Each is a standalone Markdown file.

- [Writing Lumen programs](ai/WRITING_LUMEN.md) covers source syntax, common semantic differences, and runnable examples.
- [Compiler source map](ai/COMPILER.md) follows a program through the codebase and identifies the implementation files for different kinds of changes.
- [Verification guide](ai/VERIFICATION.md) gives commands for testing the compiler and comparing a Lumen program across execution modes.
