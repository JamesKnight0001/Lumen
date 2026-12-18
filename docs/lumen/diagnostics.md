# Diagnostics and stack traces

Run a file with `lumen check` to catch front-end and code-generation errors before executing it. Use `lumen run` to see source text alongside an interpreted runtime error.

```powershell
lumen check examples/11_uncaught.lm
lumen run examples/11_uncaught.lm
```

The file passes the compile check. The interpreter prints `about to divide`, then reports the runtime error on standard error and exits with status 1. [Example source](../../examples/11_uncaught.lm)

```text
runtime error: division by zero
     5 |     let bad = 10 / 0          # fault reported here
       |     ^
stack trace:
  #0 main
```

## Compile and check errors

The CLI identifies lexer, parser, import and code-generation errors. When the diagnostic carries a line number that the CLI can find in the input, it prints the line and a caret at its first non-whitespace character. The caret locates the statement. A toolchain or link failure can instead report the external tool’s error and exit status.

## Runtime errors

The interpreter lists active Lumen function frames, innermost first. Its tail-call optimization reuses the current frame, so many tail calls can appear as one frame.

An error raised inside an imported module names that module. `lumen run` prints `--> helper.lm:5` and the line from `helper.lm`. A built executable prints `--> helper.lm:5` with the path relative to the directory the build ran in. Lines in the entry file keep the plain `line N` form.

An uncaught error in a hosted Windows executable prints `error: …` and, when known, `--> line N`, followed by the active Lumen functions, innermost first:

```text
error: division by zero
  --> line 5
stack trace:
  #0 main
```

The compiler stores each function's name just before its entry point, and the runtime finds a frame's function through the executable's unwind table. Executables therefore stay stripped of symbols. Frames in the runtime, the C library and Windows are left out. The assembly backend lists every call, like `lumen run`. LLVM builds omit functions that the optimizer inlined into their callers, so a trace can show fewer frames.

Set `LUMEN_BACKTRACE=full` to list every frame as module+offset, with the function name where known; a debugger with matching symbols can resolve the rest. Set `LUMEN_NO_STACKTRACE=1` to suppress the trace.

Both backends emit Windows x64 unwind data for every function. Debuggers, profilers, crash reporters and `longjmp` in C code can therefore walk through Lumen frames.

`try`/`catch` lets a Lumen program handle a runtime error itself. At a C-library boundary, an `export fallible fn` can return an error status to the caller. An uncaught error in an ordinary export terminates the host process. [Library error handling](dlls.md)

## Tooling output

Use `lumen decls file.lm` for declaration spans, `lumen doctor --json` for toolchain discovery and `--repro` for artifact hashes and build flags. [CLI commands](running.md) · [Build reports](toolchain.md)
