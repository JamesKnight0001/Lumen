# Checked benchmarks

`run_bench.py` times the workloads in `workloads/` on every engine and checks every run's output.

```powershell
cargo build --release --manifest-path Lumen/compiler/Cargo.toml
python Lumen/bench/run_bench.py --smoke --json smoke.json      # two small workloads, about 10 s
python Lumen/bench/run_bench.py --json benchmarks.json         # all workloads at full size
python -m unittest discover -s Lumen/bench -p "test_runner.py" # the runner's own tests
```

| Engine | How it runs |
| --- | --- |
| `vm` | `lumen run --vm` with `LUMEN_VM_STRICT=1` and `LUMEN_RUN_NATIVE=0` |
| `interp` | `lumen run --interp` with `LUMEN_RUN_NATIVE=0` |
| `llvm`, `asm` | `lumen build --backend <b>` once, then the executable. ASM runs on x86-64 Windows only. |
| `cpython` | The workload's `.py` twin, with the Python that runs the script |
| `c` | The workload's `.c` twin, built with `$CC` (or gcc/clang) at `-O2` |

Options: `--only fib,map`, `--engines vm,llvm`, `--rounds N` (default 5), `--lumen PATH` (default `$LUMEN_BIN`, then the release build).

## Rules the runner enforces

- Each workload reads its size from `BENCH_N`. `WORKLOADS` in `run_bench.py` holds the size and reviewed output for smoke and full runs.
- Every run must print exactly that output, warm-up included. A wrong output, nonzero exit, timeout or failed build fails the whole command and names the workload, engine and sample.
- An engine that cannot run here is listed as skipped, with the reason, and gets no ratio.
- `LUMEN_VM`, `LUMEN_NO_OPT`, the stress switches and `LUMEN_NO_ARENA` are cleared from the environment.
- Builds happen before timing. After one warm-up there are N alternating rounds. The report keeps every sample and gives the median wall time, process start included. When a C or CPython twin ran, it also gives the ratio to it.
- The JSON report records the commit, compiler path and version, Python, C compiler and clang versions, OS, CPU and flags.

Smoke results check the runner. They are not speed claims. To claim a speedup, write down the workload and the minimum gain first. Then compare the old and new builds on the same machine with `--rounds 5`, and treat anything inside the run-to-run spread as no change.

## Adding a workload

Add `workloads/<name>.lm`, plus a `.py` twin and a `.c` twin where one is meaningful, all reading `BENCH_N`. Add an entry to `WORKLOADS` with both sizes. Check the outputs on every engine with `--only <name> --rounds 1` before you commit them.

`large_project.py` generates projects of 400 and 1,600 modules (67,000 and 269,000 lines) and times `check` and `run`; `--build` adds an LLVM build, and another after one module changed. Four times the modules should take about four times as long.
