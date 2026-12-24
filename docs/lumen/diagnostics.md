# Diagnostics and stack traces

Run a file with `lumen check` to catch front-end and code-generation errors before executing it. Use `lumen run` to see source text alongside an interpreted runtime error.

```powershell
lumen check examples/11_uncaught.lm
lumen run examples/11_uncaught.lm
```

The file passes the compile check. The interpreter prints `about to divide`, then reports the runtime error on standard error and exits with status 1. [Example source](../../examples/11_uncaught.lm)

```text
runtime error[E0006]: division by zero
  --> examples/11_uncaught.lm:5:5
     5 |     let bad = 10 / 0          # fault reported here
       |     ^
  = help: check that the divisor is not 0 before dividing
stack trace:
  #0 main
```

## Error codes

The code in brackets names the kind of error. It is the same in `--message-format json`.

| Code | Kind | Raised by |
| --- | --- | --- |
| `E0001` | Lexer error | Text that is not a valid token, such as an unclosed string |
| `E0002` | Parse error | Tokens that do not form a statement |
| `E0003` | Import error | A module that cannot be found or read |
| `E0004` | Type error | A wrong type, an unknown name or a change to an immutable value |
| `E0005` | Other compile error | A construct that a check or a backend rejects |
| `E0006` | Runtime error | A `raise` or a fault that no `catch` handled |
| `W0001` | Warning | A name that is assigned, never read, and close to another name |

## Compile and check errors

The CLI identifies lexer, parser, import and code-generation errors. When the diagnostic carries a line number that the CLI can find in the input, it prints the line and a caret at its first non-whitespace character. The caret locates the statement. A toolchain or link failure can instead report the external tool’s error and exit status.

## Warnings

A misspelled name on the left of `=` makes a new variable, so the program runs and gives a wrong result. `lumen check` and `lumen lint` point at it:

```lumen
fn sum(rows):
    total = 0
    for r in rows:
        totl = total + r
    return total
```

```text
warning[W0001]: 'totl' is assigned but never read; did you mean 'total'? If not, call it '_totl'
  --> sum.lm:4:9
     4 |         totl = total + r
       |         ^^^^
```

A warning does not change the exit status of `lumen check`. A name that starts with an underscore gets none, and neither does a `let` at the top level, which another file can read.

## Runtime errors

An uncaught runtime error has up to five parts:

1. `runtime error[E0006]:` and the message.
2. `--> path:line:column`. The path is relative to the working directory when the file is inside it. An error inside an imported module names that module's file. The column is where the statement starts, not the part of the expression that failed.
3. The source line, with a caret under that column.
4. `= help:` and a way to fix it, for common errors: an index out of range, a missing key and a division by zero.
5. `stack trace:` and the active Lumen functions, innermost first, 16 at most. Code outside every function has no frame, so an error there prints no trace.

Functions have their source names, and a function written without a name is `<lambda>`. `pick` in the imported module `helper` is `helper.pick`:

```lumen,file: helper.lm
fn pick(xs, i):
    return xs[i]
```

```lumen,error
import .helper

fn main():
    print(helper.pick([1, 2], 9))  # error: --> helper.lm:2:5
```

```text
runtime error[E0006]: index out of range: 9, but the list has 2 items
  --> helper.lm:2:5
     2 |     return xs[i]
       |     ^
  = help: valid indexes run from 0 to len(xs) - 1; compare the index with len(xs) first
stack trace:
  #0 helper.pick
  #1 main
```

A tail call reuses the current frame, so many tail calls can appear as one frame. An error that a `catch` handled leaves no frames in a later error's trace. An error that only passes through a `defer` or `errdefer` keeps its own line and frames.

A built executable prints the same report. It holds no source text: it reads the line from the source file when the error happens. The file must still be at the recorded path, seen from the program's working directory, and its text must be the text the program was built from. Line endings do not count, so a CRLF checkout of the same text matches. Otherwise, as on a machine without the sources, the report leaves out the source line and caret:

```text
runtime error[E0006]: division by zero
  --> examples/11_uncaught.lm:5:5
  = help: check that the divisor is not 0 before dividing
stack trace:
  #0 main
```

The source line is also left out for a source file over 16 MiB and for an error inside a standard library module, which has no file. A memory fault, such as a write outside an allocation, shows the source line too.

Its paths are relative to the directory the build ran in. The build stores them, along with the statement column of each line and a 4-byte hash of each file, in the executable. An executable never stores the full path of a source, which could reveal a user name. For a file outside that directory it stores the file name and at most the parent folder, such as `src/util.lm`, and leaves the folder out when it is a user's home directory. The source line of such a file therefore appears only when the program runs in the folder that the short path starts from. A build with `-g` is different: its debug information holds the full source directory, because debuggers need it. An error in a DLL gives the line without a file. Function names in the trace need Windows; on Linux the trace lists the C library's symbols.

The compiler stores each function's name just before its entry point, and the runtime finds a frame's function through the executable's unwind table. Executables therefore stay stripped of symbols. Frames in the runtime, the C library and Windows are left out. The assembly backend lists every call, like `lumen run`. Optimized LLVM builds omit functions that were inlined into their callers or that ended in a tail call, so a trace can show fewer frames, but it always names `main`. Build with `LUMEN_NO_OPT=1` to keep a frame for every function that is not marked `@inline`. The line of the error is right either way, except in a function marked `@inline`: Lumen copies a one-line `@inline` function into its callers, and an error in it is reported at the call. Under `lumen run`, that saves the cost of a call in a hot loop.

Set `LUMEN_BACKTRACE=full` to list every frame, including those outside Lumen code, as module+offset, with the function name where known; a debugger with matching symbols can resolve the rest. Set `LUMEN_NO_STACKTRACE=1` to suppress the trace.

Both backends emit Windows x64 unwind data for every function. Debuggers, profilers, crash reporters and `longjmp` in C code can therefore walk through Lumen frames.

`try`/`catch` lets a Lumen program handle a runtime error itself. At a C-library boundary, an `export fallible fn` can return an error status to the caller. An uncaught error in an ordinary export terminates the host process. [Library error handling](dlls.md)

## Tooling output

Use `lumen decls file.lm` for declaration spans, `lumen doctor --json` for toolchain discovery and `--repro` for artifact hashes and build flags. [CLI commands](running.md) · [Build reports](toolchain.md)
