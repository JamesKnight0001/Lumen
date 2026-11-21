# Diagnostics and stack traces

Lumen reports failures in the same shape whether you run or build:

```
runtime error: division by zero
     5 |     let bad = 10 / 0
       |     ^
stack trace:
  #0 inner
  #1 main
```

## Compile and check errors

`lumen run`, `lumen build`, and `lumen check` print a category (`lex`, `parse`,
`import`, or `compile`), the message, the source line, and a caret. Backend
errors carry the source line that triggered them. Multi-error batches are not
implemented; the first error is reported.

## Runtime errors

- The interpreter records the active function frames and prints them innermost
  first. Tail calls reuse their frame, matching the native tail-call lowering.
- Native builds print the failing source line and then a native stack trace of
  `module+offset` addresses. The trace uses `RtlCaptureStackBackTrace` and
  `kernel32` only; there is no `dbghelp` dependency and no PDB symbolization, so
  use a debugger/PDB for named native frames.
- A Lumen error caught by `try` does not print a trace or unwind into C. An
  uncaught error in a DLL terminates the host process after printing the trace.
- `LUMEN_NO_STACKTRACE=1` suppresses the native trace (the source line and
  message remain).

## Machine-readable output

- `lumen doctor --json` reports toolchain paths, versions, target, backend, and
  readiness.
- `lumen decls file.lm` emits declaration spans as TSV for editor tooling.
- `--repro` writes `<artifact>.build.json` with flags, hashes, and toolchain
  versions.

Not implemented yet: a JSON diagnostics stream with columns/error codes,
multi-error recovery, and native symbolization without an external debugger.
