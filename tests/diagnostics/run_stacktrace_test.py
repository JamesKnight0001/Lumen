#!/usr/bin/env python3
"""Runtime stack-trace test: interpreter, VM and both native backends.

An uncaught error must point at its source line and list the active Lumen
functions, innermost first. Native code finds each frame's function through
the Windows unwind table and reads the name the compiler stores before the
function's entry. The assembly backend does not inline, so its trace matches
`lumen run` exactly; LLVM may inline functions, so its names must appear in
call order. LUMEN_BACKTRACE=full prints every frame as module+offset, and
reaching a system DLL there shows the unwind data covers every frame.
LUMEN_NO_STACKTRACE=1 suppresses only the native trace.
"""
from __future__ import annotations

import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
COMPILER = Path(
    os.environ.get("LUMEN_TEST_COMPILER", ROOT / "compiler" / "target" / "debug" / ("lumen.exe" if os.name == "nt" else "lumen"))
)
SOURCE = Path(__file__).resolve().parent / "stacktrace.lm"
EXPECTED = ["inner", "inner", "inner", "inner", "middle", "main"]


def run(cmd, env=None):
    return subprocess.run([str(c) for c in cmd], text=True, capture_output=True, env=env)


def require(ok, message):
    if not ok:
        print(f"FAIL: {message}", file=sys.stderr)
        raise SystemExit(1)


def trace_names(stderr: str) -> list[str]:
    """Frame names after 'stack trace:' (`  #3 middle` -> 'middle')."""
    lines = stderr.splitlines()
    if "stack trace:" not in lines:
        return []
    out = []
    for line in lines[lines.index("stack trace:") + 1 :]:
        parts = line.split()
        if len(parts) < 2 or not parts[0].startswith("#"):
            break
        out.append(parts[-1])
    return out


def is_subsequence(names: list[str], of: list[str]) -> bool:
    it = iter(of)
    return all(any(n == m for m in it) for n in names)


def main() -> int:
    if not COMPILER.exists():
        print(f"FAIL: compiler not found at {COMPILER}", file=sys.stderr)
        return 1

    for engine, env in (("vm", None), ("interpreter", dict(os.environ, LUMEN_VM="0"))):
        proc = run([COMPILER, "run", SOURCE], env=env)
        require(proc.returncode != 0, f"{engine}: unexpectedly succeeded")
        require("runtime error" in proc.stderr and "boom" in proc.stderr, f"{engine}: missing error: {proc.stderr!r}")
        names = trace_names(proc.stderr)
        require(names == EXPECTED, f"{engine}: trace {names}, expected {EXPECTED}")
        print(f"PASS: {engine} trace names every frame")

    with tempfile.TemporaryDirectory(prefix="lumen_trace_") as td:
        for backend in ("asm", "llvm") if os.name == "nt" else ("llvm",):
            exe = Path(td) / f"trace_{backend}.exe"
            build = run([COMPILER, "build", SOURCE, "--backend", backend, "-o", exe])
            require(build.returncode == 0, f"{backend}: build failed:\n{build.stderr}")
            proc = run([exe])
            require(proc.returncode != 0, f"{backend}: error exited zero")
            require("runtime error[E0006]: boom" in proc.stderr, f"{backend}: missing error message")
            require("stacktrace.lm:3:9" in proc.stderr, f"{backend}: missing source line")
            names = trace_names(proc.stderr)
            if backend == "asm":
                require(names == EXPECTED, f"asm: trace {names}, expected {EXPECTED}\n{proc.stderr}")
            else:
                require(len(names) >= 2 and is_subsequence(names, EXPECTED),
                        f"llvm: trace {names} is not in call order of {EXPECTED}\n{proc.stderr}")
            print(f"PASS: {backend} native trace names {names}")

            full = run([exe], env=dict(os.environ, LUMEN_BACKTRACE="full"))
            lines = [l for l in full.stderr.splitlines() if l.strip().startswith("#")]
            require(any("+0x" in l for l in lines), f"{backend}: full trace lacks module offsets")
            system = ("kernel32.dll", "ntdll.dll") if os.name == "nt" else ("libc.so",)
            require(any(library in l.lower() for l in lines for library in system),
                    f"{backend}: full trace stops before the system libraries:\n{full.stderr}")
            print(f"PASS: {backend} full trace unwinds to the system libraries ({len(lines)} frames)")

            muted = run([exe], env=dict(os.environ, LUMEN_NO_STACKTRACE="1"))
            require("stack trace:" not in muted.stderr, f"{backend}: opt-out ignored")
            require("runtime error[E0006]: boom" in muted.stderr, f"{backend}: opt-out dropped the error")

    print("PASS: stack trace test")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
