# Verifying Lumen changes

Run every PowerShell block from the **Lumen repository root**, the directory containing `compiler/` and `examples/`. Hosted native checks target Windows x86-64. LLVM builds use clang and lld, ASM builds use MinGW-w64 GCC, and the service and differential runners use Python 3. [Compiler and backend paths](COMPILER.md)

## One-command gate

`tests/gate.py` runs the suites below in order and reports each one as PASS, FAIL or SKIP with a reason. The fast level builds the debug CLI, runs the Cargo tests and runs the differential suite on the default VM engine. The full level adds clippy with warnings denied, the interpreter run of the differential suite, a sweep under `LUMEN_GC_STRESS=1` and `LUMEN_CYCLE_STRESS=1`, the C runtime harnesses, and the DLL, ABI, stack-trace, thread, freestanding and Dodge replay suites, the doc-example checker, and 200 fuzzed programs per generator. The nightly level adds 1,000 more programs per generator, from `LUMEN_FUZZ_FIRST_SEED` (default 1001). It also runs the Lumenlance, Lumen_lang and packages tests when those sibling folders sit next to this checkout.

```powershell
python .\tests\gate.py fast
python .\tests\gate.py full
python .\tests\gate.py nightly
python .\tests\gate.py full --only abi,threads   # selected suites; the rest report SKIP
python .\tests\gate.py full --list               # print the plan without running it
python .\tests\gate.py full --changed main       # the suites for what this branch changed; run it before a merge
```

A suite that times out, runs zero cases, or is missing a required input fails. A child that prints `SKIP` and exits 0 is reported as SKIP, not PASS. Each run writes `tests/gate-report.json` (commit, platform, compiler, per-suite command, duration, exit code, case counts and reasons) and keeps every suite's output under `tests/.gate-logs/<run id>/`. Pass `--scope checkout` to leave out the sibling repositories. `ci.yml` runs the full level this way on Linux and Windows, and `nightly.yml` runs the nightly level with new seeds each night. Both keep the report and logs as artifacts.

## Cargo tests and CLI

Run the tracked Rust unit and integration tests, then build the debug CLI used in the examples below. Rebuild it after editing the embedded C runtime. [Cargo manifest](../../compiler/Cargo.toml) · [Integration tests](../../compiler/tests/integration.rs)

```powershell
cargo test --manifest-path .\compiler\Cargo.toml
cargo build --manifest-path .\compiler\Cargo.toml
```

For a focused change, run the matching Cargo filter. The first checks interpreter output against tracked goldens for map deletion, NaN keys, closures, and Dodge replays. The second drives a REPL across submissions. The third exercises the freestanding IR generator.

```powershell
cargo test --manifest-path .\compiler\Cargo.toml --test integration language::ordered_maps_closures_and_replays_match_golden_output -- --exact
cargo test --manifest-path .\compiler\Cargo.toml --test integration language::repl_closures_preserve_names_and_captures_between_submissions -- --exact
cargo test --manifest-path .\compiler\Cargo.toml --lib freestanding::tests
```

## Check one fixture on both native backends

Build the tracked ordered-map fixture with each backend and compare its output lines, in order, with the same golden used by Cargo. The generated files go in the temporary directory. [Fixture](../../tests/regressions/ordered_map_deletion.lm) · [Expected output](../../tests/expected/tests__regressions__ordered_map_deletion.lm.txt)

```powershell
$lumen = '.\compiler\target\debug\lumen.exe'
$source = '.\tests\regressions\ordered_map_deletion.lm'
$golden = '.\tests\expected\tests__regressions__ordered_map_deletion.lm.txt'
$expected = (Get-Content -LiteralPath $golden) -join [char]10
foreach ($backend in 'llvm', 'asm') {
    $exe = Join-Path $env:TEMP "lumen-ordered-map-$backend-$PID.exe"
    & $lumen build $source --backend $backend -o $exe
    if ($LASTEXITCODE -ne 0) { throw "$backend build failed" }
    $actual = & $exe
    if ($LASTEXITCODE -ne 0 -or ($actual -join [char]10) -cne $expected) {
        throw "$backend ordered-map output differs or the program failed"
    }
}
```

## Differential suite

The runner `tests/run_tests.py`, its cases, the goldens in `tests/expected/` and the harnesses under `tests/` are tracked, and CI runs the runner on every push. Loose benchmark scripts in `tests/` and `bench/` stay local. The runner uses the debug CLI built above by default; set `LUMEN_BIN` to test another build. Leave `LUMEN_NO_OPT` unset so the first pass exercises the optimizer. [Ignore rules](../../.gitignore) · [Cargo cases using tracked fixtures](../../compiler/tests/integration.rs)

```powershell
python .\tests\run_tests.py
```

For each `both` case the runner runs the VM, the tree interpreter and the LLVM and ASM executables, each with the optimizer on and off, and compares every output with the expected text after normalizing newlines. A `native` case does so with LLVM and ASM only, for programs that `lumen run` does not run in process, such as those with `thread.spawn`. The comment above `CASES` lists all modes. For a release CLI, build with `cargo build --release --manifest-path .\compiler\Cargo.toml` and set `$env:LUMEN_TEST_COMPILER = (Resolve-Path .\compiler\target\release\lumen.exe).Path` before running the suite. A build or a run that has not ended after 300 seconds is stopped and fails its case; `LUMEN_TEST_TIMEOUT` sets another limit. Each run builds into a temporary folder of its own.

## Library reference

`docs/syntax/library.md` has a row for each library function. `lumen doc <module>` prints its rows, and a Cargo test fails when a function has no row, a row has no function, or their parameters differ. The full gate runs every example of the page on the interpreter, the VM, LLVM and, on Windows, ASM:

```powershell
python .\tests\docs\run_library.py
```

## Differential fuzzing

`tests/fuzz/run_fuzz.py` runs five program generators and compares the
engines on each program. The interpreter is the reference. The strict VM runs
every program, and LLVM and ASM builds run every fifth. `gen.py` covers
arithmetic, control flow, functions, lists and maps. `gen2.py` covers string,
list and map methods, float spelling, structs and errors. `gen3.py` covers
64-bit integers and their overflow, bit operations, enums with `match`, closures and nested
lists. `gen4.py` covers loops, `try` and early exits. `gen5.py` covers values
kept across calls: methods, closures that update captured variables, default
arguments, recursion with many parameters, shared lists, maps and structs,
payload enums and `defer`. A program is flagged when an engine's output differs, the reference
stops on an error, an engine times out, a build fails, or an engine prints
nothing.

```powershell
python .\tests\fuzz\run_fuzz.py                       # 200 seeds per generator (the full gate)
python .\tests\fuzz\run_fuzz.py --seeds 1000 --first-seed 1001   # the nightly size
python .\tests\gate.py nightly                         # full, plus fuzz-nightly
```

Each flagged program is saved under `tests/fuzz/failures/gen<g>-<seed>/`
(ignored by Git). The directory holds `source.lm`, every engine's raw stdout
and stderr, and `meta.json` with the commands, environment, exit codes,
reasons and a `replay` line. Generation is deterministic, so the replay line
regenerates the same program in any directory. Add `--no-opt` to compare with
the Lumen optimizer off. `LUMEN_BIN` or `--lumen` selects the compiler.

### Broken input

The interpreter and the VM read formats in Rust, native programs in C.
`tests/fuzz/parsers.py` gives the same damaged JSON, archives, dates, patterns,
numbers, URLs and paths to all four engines and compares every answer. The full
gate runs 400 texts per reader, the nightly gate 5,000 from another seed. A new
function that reads a format gets a line in `readers()` in
`tests/fuzz/parsers.lm`.

```powershell
python .\tests\fuzz\parsers.py --seed 7 --count 3000
```

`tests/fuzz/format_specs.py` does the same for the format specs of f-strings
and compares the engines with Python's `format`. The full gate runs 1,000 specs.

### Without memory

`tests/memory/limits.py` runs native programs under memory limits from too small
to large enough. Each run must give the right answer or end with
`lumen: out of memory`. In the C runtime use `rt_alloc`, `rt_alloc_zero` and
`rt_grow` for buffers: they never return NULL. The limit is a Windows job
object, so the suite reports SKIP on other systems.

`tests/memory/tensors.py` measures the process of a program that makes tensors,
on the four engines: the bytes per element, the error for a tensor larger than
the memory of the machine, and the error without free memory. The elements come
from `rt_tensor_buffer` in the C runtime and from `src/tensor_memory.rs` in the
interpreter and the VM, which ask for the size of the machine before `malloc`.
It runs on Windows and Linux.

### Debug information

`tests/toolchain/debugger.py` builds a program of two files with `-g` and drives
a debugger: `dbgeng.dll`, the engine of WinDbg that every Windows has, and gdb
where it is installed. It checks breakpoints by file and line, steps, caller
frames, the values of variables, and the symbols of a kernel driver. The
`debug-builds` suite of the gate runs the fixtures with `-g`
(`LUMEN_TEST_DEBUG_BUILDS=1`, LLVM only through `LUMEN_TEST_ENGINE=llvm`).
`tests/freestanding/run_kernel_example_test.py` makes the example kernel fault
in QEMU and finds the source line of each reported address.

## C interop oracles

- `python tests/interop/layout.py` compares repr(C) `sizeof`, `alignof` and `offsetof` with C. It runs on every host engine and, through clang, on every target.
- `python tests/interop/call_abi.py` builds one C library and one C driver from a case table, and makes the same `extern` calls from Lumen. Scalar and pointer cases must print C's values on all four engines. By-value struct cases must match on LLVM and ASM, and the interpreted engines must reject them.
- `python tests/interop/bindgen_headers.py` runs `lumen bindgen` on `bindgen_sample.h` and, when the C compiler finds them, on the zlib, sqlite3 and curl headers. The bindings must compile, match C's record sizes and alignments, and give C's results on all four engines. A header that is not installed is reported as SKIP.
- To prove a check compares something, run `--mutate CASE.INDEX=TYPE`, for example `--mutate mixed.1=f64`. That declares one parameter wrongly, and the run must fail.

## Wrong arguments

- `python tests/fuzz/wrong_arguments.py` calls every function of `docs/syntax/library.md` and every method with values of the wrong type and size, on all four engines, and reports each call that ends the program or hangs. Every call has to give the same value or the same error text on all engines. Only the values of the functions in the table `VARIES` may differ, which holds the reason for each. For methods it also checks the text itself: each wrong argument has to give `rfind() takes a string, got i64`, with the types from the table `TAKES`. What the functions of the library take is in `compiler/src/library_arguments.rs`: a new function with an argument that has one type gets a letter there, and all engines check it. `--module bits` runs one module. Functions that trust an address, wait for somebody or reach other computers are left out; the script names them.

## Encrypted WebSockets

- `python tests/tls/ws_client.py` runs `ws.connect` and `net.tls_connect` against TLS servers on loopback, on every engine with the optimizer on and off: messages of all sizes, a reader and a writer thread, a cut connection, and certificates that have to be refused. `--engine vm` runs one engine. The programs trust the authority of the tests through `SSL_CERT_FILE`. `tests/tls/make_certificates.sh` made the certificates, which are valid until 2124.

## Ports from Python

- `python tests/ports/run_ports_test.py` compares the programs in `examples/ports` with the CPython 3.11 programs they were ported from, through `lumen run` and as LLVM builds: output, exit status and written files of `json.tool` and of the report script, and status, chosen headers and body of the replies of `http.server` on loopback ports. It says SKIP without a CPython 3.11; set `LUMEN_CPYTHON` to name one. `--only json_tool,report` picks ports. Run it after changes to `io`, `http`, `net`, `csv`, f-string formats or the examples. The gate's `python-ports` suite runs it at the full level.

## Optional C runtime checks

The tracked C harness calls the runtime directly and checks ordered-map deletion, compaction, ordering, and GC roots on both the heap and the arena. Compile it separately with MinGW-w64 GCC. [Ordered-map harness](../../compiler/tests/ordered_map_runtime.c) · [C runtime](../../compiler/runtime/lumen_rt.c)

```powershell
$mapTest = Join-Path $env:TEMP "lumen-ordered-map-runtime-$PID.exe"
gcc -O2 .\compiler\tests\ordered_map_runtime.c -o $mapTest -lm -lws2_32
if ($LASTEXITCODE -ne 0) { throw 'Ordered-map harness build failed' }
& $mapTest
```

In a checkout with the local `tests/phase0_runtime_safety.c` harness, run the broader runtime assertions the same way.

```powershell
$runtimeTest = Join-Path $env:TEMP "lumen-phase0-runtime-$PID.exe"
gcc -O2 .\tests\phase0_runtime_safety.c -o $runtimeTest -lm -lws2_32
if ($LASTEXITCODE -ne 0) { throw 'Runtime harness build failed' }
& $runtimeTest
```

## Dodge replay and service

Build every example, run the ones that no other suite runs, and check that each one has a test and a line in `examples/README.md`. Programs with windows open on a desktop that nobody sees; the script checks their titles and closes them:

```powershell
python .\tests\examples.py
```

Check the graphics client through both hosted generators, run the deterministic replay fixture, and exercise the score server and wire client on loopback. The service test launches its own processes in interpreter, LLVM, and ASM modes. Append `--modes interp` to the Python command for an interpreter-only check. [Replay fixture](../../examples/dodge/replay_fixture.lm) · [Service test](../../examples/dodge/test_service.py) · [Running the game](../../examples/dodge/README.md)

```powershell
.\compiler\target\debug\lumen.exe check .\examples\dodge\game.lm
.\compiler\target\debug\lumen.exe run .\examples\dodge\replay_fixture.lm
python .\examples\dodge\test_service.py --lumen .\compiler\target\debug\lumen.exe
```
