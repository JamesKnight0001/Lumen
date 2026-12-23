#!/usr/bin/env python3
"""Garbage collection inside Lumen DLL exports (Windows, gcc).

Builds tests/dll/gc_lib.lm as a DLL with both native backends and runs
gc_host.c against it:

* depth: the first export call is made from deep in the host's stack and
  later calls from shallow frames, normally and with LUMEN_GC_STRESS=1. The
  collector must scan the stack of the call in progress.
* churn: after a fallible export has returned an error, 20,000 and 200,000
  calls of a straight-line export returning a string. The blocks still
  allocated afterwards must not grow with the call count (exports collect
  after converting their result), and every block the runtime frees must be
  one the installed allocator returned.
* threads: 400 and 20,000 threads of the host, eight at a time, call exports
  and end without a word to the library. Each adds to an object that another
  thread made. No result may be wrong, also under stress, and no block may
  stay behind for each thread.
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
COMPILER = Path(os.environ.get("LUMEN_TEST_COMPILER") or ROOT / "compiler" / "target" / "debug" / "lumen.exe")
HERE = Path(__file__).resolve().parent
LIB = HERE / "gc_lib.lm"
HOST = HERE / "gc_host.c"

# Live blocks after the churn runs: the runtime's own tables plus at most
# a collection budget's worth of garbage. Without collection the 20,000-call
# run alone leaves 80,000.
MAX_LIVE = 6000
# After the threads runs up to about 4,100 objects that threads shared may wait
# for the next collection, each with one to three blocks.
MAX_LIVE_THREADS = 14000


def run(cmd, cwd=None, env=None):
    return subprocess.run(
        [str(c) for c in cmd], cwd=cwd, env=env, capture_output=True, text=True, timeout=300
    )


def main() -> int:
    if sys.platform != "win32":
        print("SKIP: Windows-only DLL test")
        return 0
    if not COMPILER.exists():
        print(f"FAIL: compiler not found at {COMPILER}", file=sys.stderr)
        return 1
    if shutil.which("gcc") is None:
        print("FAIL: gcc must be on PATH", file=sys.stderr)
        return 1
    failures = []
    with tempfile.TemporaryDirectory(prefix="lumen_dll_gc_") as td:
        for backend in ("asm", "llvm"):
            out = Path(td) / backend
            out.mkdir()
            b = run([COMPILER, "build", LIB, "--kind", "cdylib", "--backend", backend, "-o", out / "gc_lib.dll"])
            if b.returncode != 0:
                failures.append(f"{backend}: DLL build failed:\n{b.stdout}{b.stderr}")
                continue
            cc = run(["gcc", "-O1", "-I", out, HOST, out / "gc_lib.dll.a", "-o", out / "gc_host.exe"])
            if cc.returncode != 0:
                failures.append(f"{backend}: host build failed:\n{cc.stdout}{cc.stderr}")
                continue
            exe = out / "gc_host.exe"
            for stress in ("0", "1"):
                env = dict(os.environ, LUMEN_GC_STRESS=stress)
                r = run([exe, "depth"], cwd=out, env=env)
                if r.returncode != 0 or r.stdout.strip() != "depth ok":
                    failures.append(
                        f"{backend}: depth (stress={stress}) exit {r.returncode}: {r.stdout.strip()} {r.stderr.strip()}"
                    )
            lives = []
            for n in (20000, 200000):
                r = run([exe, "churn", n], cwd=out)
                text = r.stdout.strip()
                if r.returncode != 0 or not text.startswith("churn live="):
                    failures.append(f"{backend}: churn {n} exit {r.returncode}: {text} {r.stderr.strip()}")
                    continue
                fields = dict(kv.split("=") for kv in text.split()[1:])
                live, foreign = int(fields["live"]), int(fields["foreign"])
                lives.append(live)
                if foreign:
                    failures.append(f"{backend}: churn {n}: {foreign} frees of blocks the allocator never returned")
                if live > MAX_LIVE:
                    failures.append(f"{backend}: churn {n}: {live} blocks still live (limit {MAX_LIVE})")
            for n, stress in ((400, "0"), (20000, "0"), (400, "1")):
                r = run([exe, "threads", n], cwd=out, env=dict(os.environ, LUMEN_GC_STRESS=stress))
                text = r.stdout.strip()
                if r.returncode != 0 or not text.startswith("threads wrong=0 "):
                    failures.append(f"{backend}: threads {n} (stress={stress}) exit {r.returncode}: {text} {r.stderr.strip()}")
                    continue
                fields = dict(kv.split("=") for kv in text.split()[1:])
                lives.append(int(fields["live"]))
                if int(fields["foreign"]) or lives[-1] > MAX_LIVE_THREADS:
                    failures.append(f"{backend}: threads {n} (stress={stress}): {text} (limit {MAX_LIVE_THREADS} live)")
            if not failures:
                print(f"PASS: {backend} depth, churn and threads (live blocks {lives})")
    for f in failures:
        print(f"FAIL: {f}", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
