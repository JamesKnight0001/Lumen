#!/usr/bin/env python3
"""Checked, reproducible benchmarks for Lumen (PERF-19).

    python Lumen/bench/run_bench.py --smoke --json smoke.json
    python Lumen/bench/run_bench.py --json benchmarks.json

Every workload in bench/workloads runs on each engine: the strict bytecode VM
(`run --vm`, LUMEN_VM_STRICT=1), the tree interpreter (`run --interp`), LLVM
and x86-64 ASM executables, CPython and, where a .c file exists, C at -O2.
Each run reads its size from BENCH_N. Every sample, warm-up included, must
print the reviewed output in WORKLOADS; a wrong output, a failed build or a
timeout fails the whole run and names the workload, engine and sample. An
engine that cannot run here (no clang, no C compiler, ASM off x86-64
Windows) is reported as skipped with its reason, never as a result.

Native programs are built once, outside the timings. After one warm-up the
engines run in five alternating rounds; the report keeps every raw sample
and the median wall time, which includes process start. Smoke data is for
checking the runner, not for speed claims.
"""
from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
WORK = HERE / "workloads"
EXE = ".exe" if os.name == "nt" else ""

# name -> sizes and reviewed outputs. "smoke" sizes keep the smoke run short.
WORKLOADS = {
    "fib": {"kind": "numeric", "smoke": ("24", "46368\n"), "full": ("32", "2178309\n")},
    "map": {"kind": "numeric", "smoke": ("100000", "949995000\n"), "full": ("1000000", "94999950000\n")},
    "intloop": {"kind": "numeric", "smoke": ("100000", "518430\n"), "full": ("2000000", "970601\n")},
    "floatloop": {"kind": "numeric", "smoke": ("100000", "2418733978\n"), "full": ("2000000", "567668006275\n")},
    "nbody_matmul": {"kind": "numeric", "smoke": ("2000", "-169071606\n66096000\n"), "full": ("20000", "-169089262\n66096000\n")},
    "mapstr": {"kind": "dynamic", "smoke": ("4", "997\n24\n"), "full": ("40", "997\n240\n")},
    "strings": {"kind": "dynamic", "smoke": ("20000", "188890\n"), "full": ("200000", "2088890\n")},
    "structs": {"kind": "dynamic", "smoke": ("200000", "833339583\n"), "full": ("2000000", "833333958333\n")},
    "sort": {"kind": "dynamic", "smoke": ("50000", "37\n498589\n"), "full": ("500000", "0\n499924\n")},
    "closures": {"kind": "dynamic", "smoke": ("100000", "7500050000\n"), "full": ("1000000", "750000500000\n")},
}
SMOKE = ("fib", "mapstr")
ENGINES = ("vm", "interp", "llvm", "asm", "cpython", "c")

# Overrides that would change which engine or optimizer runs.
CLEARED_ENV = ("LUMEN_VM", "LUMEN_VM_STRICT", "LUMEN_RUN_NATIVE", "LUMEN_NO_OPT",
               "LUMEN_GC_STRESS", "LUMEN_CYCLE_STRESS", "LUMEN_NO_ARENA")


class BenchError(Exception):
    """A required run failed: the whole benchmark fails."""


def run_cmd(cmd, env, timeout):
    """Run one command; returns (returncode, stdout, stderr, seconds)."""
    start = time.perf_counter()
    try:
        p = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None, "", f"timed out after {timeout}s", time.perf_counter() - start
    return p.returncode, p.stdout.replace("\r\n", "\n"), p.stderr, time.perf_counter() - start


def base_env():
    env = {k: v for k, v in os.environ.items() if k not in CLEARED_ENV}
    return env


def lumen_bin(explicit=None):
    if explicit:
        return Path(explicit)
    if os.environ.get("LUMEN_BIN"):
        return Path(os.environ["LUMEN_BIN"])
    return ROOT / "compiler" / "target" / "release" / f"lumen{EXE}"


def c_compiler():
    for name in (os.environ.get("CC"), "gcc", "clang", "cc"):
        if name and shutil.which(name):
            return shutil.which(name)
    return None


def asm_supported():
    return os.name == "nt" and platform.machine().lower() in ("amd64", "x86_64")


def first_line(cmd):
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=30)
        return (p.stdout or p.stderr).strip().splitlines()[0]
    except (OSError, IndexError, subprocess.TimeoutExpired):
        return None


def prepare(name, engine, lumen, tmp, run=run_cmd):
    """The command that runs `name` on `engine`, building it first if needed.
    Returns (cmd, env_extra) or raises SkipEngine / BenchError."""
    lm = WORK / f"{name}.lm"
    if engine == "vm":
        return [str(lumen), "run", "--vm", str(lm)], {"LUMEN_VM_STRICT": "1", "LUMEN_RUN_NATIVE": "0"}
    if engine == "interp":
        return [str(lumen), "run", "--interp", str(lm)], {"LUMEN_RUN_NATIVE": "0"}
    if engine in ("llvm", "asm"):
        if engine == "asm" and not asm_supported():
            raise SkipEngine("the ASM backend targets x86-64 Windows")
        if engine == "llvm" and not (shutil.which("clang") or shutil.which("clang.exe")):
            raise SkipEngine("clang not found on PATH")
        out = Path(tmp) / f"{name}_{engine}{EXE}"
        rc, so, se, _ = run([str(lumen), "build", "--backend", engine, str(lm), "-o", str(out)],
                            base_env(), 600)
        if rc != 0 or not out.exists():
            raise BenchError(f"{name}/{engine}: build failed: {(se or so).strip()[:300]}")
        return [str(out)], {}
    if engine == "cpython":
        py = WORK / f"{name}.py"
        if not py.exists():
            raise SkipEngine("no CPython reference for this workload")
        return [sys.executable, str(py)], {}
    if engine == "c":
        src = WORK / f"{name}.c"
        if not src.exists():
            raise SkipEngine("no C reference for this workload")
        cc = c_compiler()
        if not cc:
            raise SkipEngine("no C compiler (set CC or install gcc/clang)")
        out = Path(tmp) / f"{name}_c{EXE}"
        rc, so, se, _ = run([cc, "-O2", str(src), "-o", str(out)], base_env(), 300)
        if rc != 0:
            raise BenchError(f"{name}/c: build failed: {(se or so).strip()[:300]}")
        return [str(out)], {}
    raise BenchError(f"unknown engine {engine}")


class SkipEngine(Exception):
    pass


def check_sample(name, engine, sample, result, expected):
    rc, out, err, _ = result
    if rc is None:
        raise BenchError(f"{name}/{engine} sample {sample}: {err}")
    if rc != 0:
        raise BenchError(f"{name}/{engine} sample {sample}: exit {rc}: {err.strip()[:300]}")
    if out != expected:
        raise BenchError(f"{name}/{engine} sample {sample}: output {out!r}, expected {expected!r}")


def bench(names, mode, engines, lumen, rounds=5, timeout=600, run=run_cmd):
    results = {}
    with tempfile.TemporaryDirectory(prefix="lumen_bench_") as tmp:
        for name in names:
            n, expected = WORKLOADS[name][mode]
            entry = {"kind": WORKLOADS[name]["kind"], "n": n, "expected": expected, "engines": {}}
            ready = {}
            for engine in engines:
                try:
                    ready[engine] = prepare(name, engine, lumen, tmp, run)
                except SkipEngine as e:
                    entry["engines"][engine] = {"status": "skipped", "reason": str(e)}
            # Warm-up (checked, not timed), then alternating timed rounds.
            order = list(ready)
            samples = {e: [] for e in order}
            for rnd in range(rounds + 1):
                seq = order if rnd % 2 == 0 else list(reversed(order))
                for engine in seq:
                    cmd, extra = ready[engine]
                    env = base_env()
                    env.update(extra)
                    env["BENCH_N"] = n
                    res = run(cmd, env, timeout)
                    check_sample(name, engine, "warm-up" if rnd == 0 else rnd, res, expected)
                    if rnd:
                        samples[engine].append(round(res[3], 4))
            for engine in order:
                cmd, extra = ready[engine]
                entry["engines"][engine] = {
                    "status": "ok", "command": cmd, "env": extra,
                    "samples_s": samples[engine], "median_s": statistics.median(samples[engine]),
                }
            ref = entry["engines"].get("c", {}).get("median_s") or entry["engines"].get("cpython", {}).get("median_s")
            if ref:
                for e in entry["engines"].values():
                    if e["status"] == "ok":
                        e["ratio_to_ref"] = round(e["median_s"] / ref, 3)
                entry["reference"] = "c" if entry["engines"].get("c", {}).get("status") == "ok" else "cpython"
            results[name] = entry
    return results


def environment(lumen):
    rev = first_line(["git", "-C", str(ROOT), "rev-parse", "HEAD"])
    return {
        "commit": rev,
        "compiler": str(lumen),
        "compiler_version": first_line([str(lumen), "version"]),
        "python": sys.version.split()[0],
        "c_compiler": first_line([c_compiler(), "--version"]) if c_compiler() else None,
        "clang": first_line(["clang", "--version"]) if shutil.which("clang") else None,
        "machine": platform.machine(),
        "os": platform.platform(),
        "cpu": platform.processor(),
        "flags": {"c": "-O2", "vm": "LUMEN_VM_STRICT=1 LUMEN_RUN_NATIVE=0",
                  "interp": "LUMEN_RUN_NATIVE=0", "cleared": list(CLEARED_ENV)},
    }


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--smoke", action="store_true", help="two small workloads (checks the runner)")
    ap.add_argument("--json", metavar="PATH", help="write the report here")
    ap.add_argument("--lumen", help="compiler to use (default: LUMEN_BIN or the release build)")
    ap.add_argument("--only", help="comma-separated workloads")
    ap.add_argument("--engines", default=",".join(ENGINES), help="comma-separated engines")
    ap.add_argument("--rounds", type=int, default=5)
    args = ap.parse_args(argv)

    lumen = lumen_bin(args.lumen)
    if not lumen.exists():
        print(f"FAIL: compiler not found at {lumen} (build with cargo build --release, or pass --lumen)")
        return 1
    mode = "smoke" if args.smoke else "full"
    names = args.only.split(",") if args.only else (list(SMOKE) if args.smoke else list(WORKLOADS))
    engines = [e for e in args.engines.split(",") if e]
    unknown = [n for n in names if n not in WORKLOADS] + [e for e in engines if e not in ENGINES]
    if unknown:
        print(f"FAIL: unknown workload or engine: {', '.join(unknown)}")
        return 1
    try:
        results = bench(names, mode, engines, lumen, rounds=args.rounds)
    except BenchError as e:
        print(f"FAIL: {e}")
        return 1
    report = {"schema": 1, "mode": mode, "rounds": args.rounds, "warmup": 1,
              "environment": environment(lumen), "workloads": results}
    for name, entry in results.items():
        for engine, e in entry["engines"].items():
            if e["status"] == "ok":
                ratio = f"  x{e['ratio_to_ref']}" if "ratio_to_ref" in e else ""
                print(f"{name:9} {engine:8} median {e['median_s']:.3f}s{ratio}")
            else:
                print(f"{name:9} {engine:8} SKIPPED: {e['reason']}")
    if args.json:
        Path(args.json).write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(f"report: {args.json}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
