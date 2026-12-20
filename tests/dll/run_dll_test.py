#!/usr/bin/env python3
"""End-to-end Windows DLL ABI test for Lumen.

Builds the same `export fn` fixture through the asm and LLVM backends, verifies
the PE export table with objdump, compiles a separate C consumer against the
generated header/import library, and runs it. The consumer also resolves `add`
through LoadLibraryA/GetProcAddress.

This is intentionally a separate script: it needs a Windows host, gcc, objdump,
and the native toolchains, while `run_tests.py` is the portable differential
suite.
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
COMPILER = ROOT / "compiler" / "target" / "debug" / "lumen.exe"
LIB = Path(__file__).resolve().parent / "mathlib.lm"
CONSUMER = Path(__file__).resolve().parent / "consumer.c"

EXPECTED_EXPORTS = {
    "add",
    "scale",
    "neg",
    "sum5",
    "sum8",
    "mix",
    "ping",
    # Public C ABI helpers every Lumen DLL provides (see docs/lumen/dlls.md).
    "lumen_set_allocator",
    "lumen_thread_attach",
    "lumen_thread_detach",
}
PUBLIC_RUNTIME_EXPORTS = {"lumen_set_allocator", "lumen_thread_attach", "lumen_thread_detach"}
EXPECTED_LINES = [
    "init",
    "add=3",
    "scale=10.00",
    "neg=-7",
    "sum5=15",
    "sum8=36",
    "mix=4.25",
    "ping",
    "dyn=12",
]


def run(cmd, cwd=None):
    return subprocess.run(
        [str(c) for c in cmd],
        cwd=str(cwd) if cwd else None,
        text=True,
        capture_output=True,
    )


def require(ok, message):
    if not ok:
        print(f"FAIL: {message}", file=sys.stderr)
        raise SystemExit(1)


def exported_names(dll: Path) -> set[str]:
    out = run(["objdump", "-p", dll])
    require(out.returncode == 0, f"objdump failed:\n{out.stderr}")
    names = set()
    in_table = False
    for line in out.stdout.splitlines():
        if "Ordinal/Name Pointer" in line:
            in_table = True
            continue
        if in_table:
            if not line.strip():
                break
            if line.lstrip().startswith("["):
                parts = line.split()
                if parts:
                    names.add(parts[-1])
    return names


def main() -> int:
    if os.name != "nt":
        print("SKIP: the DLL ABI test requires Windows")
        return 0
    if not COMPILER.exists():
        print(f"FAIL: compiler not found at {COMPILER}", file=sys.stderr)
        return 1
    if shutil.which("gcc") is None or shutil.which("objdump") is None:
        print("FAIL: gcc and objdump must be on PATH", file=sys.stderr)
        return 1

    with tempfile.TemporaryDirectory(prefix="lumen_dll_") as td:
        base = Path(td)
        for backend in ("asm", "llvm"):
            outdir = base / backend
            outdir.mkdir()
            dll = outdir / "mathlib.dll"

            build = run(
                [
                    COMPILER,
                    "build",
                    LIB,
                    "--kind",
                    "cdylib",
                    "--backend",
                    backend,
                    "-o",
                    dll,
                ]
            )
            require(
                build.returncode == 0,
                f"{backend}: DLL build failed:\n{build.stdout}\n{build.stderr}",
            )
            require(dll.exists(), f"{backend}: {dll} was not produced")
            require(
                (outdir / "mathlib.h").exists(),
                f"{backend}: generated header missing",
            )
            require(
                (outdir / "mathlib.dll.a").exists(),
                f"{backend}: import library missing",
            )

            names = exported_names(dll)
            require(
                names == EXPECTED_EXPORTS,
                f"{backend}: exports are {sorted(names)}, expected {sorted(EXPECTED_EXPORTS)}",
            )
            require(
                not any(
                    n.startswith("lm_") or (n.startswith("lumen_") and n not in PUBLIC_RUNTIME_EXPORTS)
                    for n in names
                ),
                f"{backend}: internal symbol leaked into the export table",
            )
            require("main" not in names, f"{backend}: DLL exports an executable entry point")

            shutil.copy(CONSUMER, outdir / "consumer.c")
            cc = run(
                [
                    "gcc",
                    "consumer.c",
                    "-I.",
                    '-DDLL_NAME="mathlib.dll"',
                    "mathlib.dll.a",
                    "-o",
                    "consumer.exe",
                ],
                cwd=outdir,
            )
            require(
                cc.returncode == 0,
                f"{backend}: C consumer build failed:\n{cc.stdout}\n{cc.stderr}",
            )
            ran = run([outdir / "consumer.exe"], cwd=outdir)
            require(
                ran.returncode == 0,
                f"{backend}: C consumer failed ({ran.returncode}):\n{ran.stdout}\n{ran.stderr}",
            )
            lines = ran.stdout.splitlines()
            require(
                lines == EXPECTED_LINES,
                f"{backend}: consumer output mismatch\nexpected={EXPECTED_LINES!r}\nactual={lines!r}\nstderr={ran.stderr}",
            )
            require(
                lines.count("init") == 1,
                f"{backend}: top-level initialization ran {lines.count('init')} times, expected once",
            )
            print(f"PASS: {backend} DLL + C consumer ({', '.join(sorted(names))})")

    # Negative case: a DLL with no exports must be rejected rather than silently
    # producing an unusable image.
    with tempfile.TemporaryDirectory(prefix="lumen_dll_bad_") as td:
        bad = Path(td) / "noexports.lm"
        bad.write_text('fn main():\n    print("x")\n', encoding="utf-8")
        res = run(
            [COMPILER, "build", bad, "--kind", "cdylib", "-o", Path(td) / "bad.dll"]
        )
        require(res.returncode != 0, "cdylib without export fn unexpectedly succeeded")
        require(
            "requires at least one" in (res.stdout + res.stderr),
            "missing actionable no-export diagnostic",
        )

        bad_type = Path(td) / "badtype.lm"
        bad_type.write_text(
            'export fn bad(x: dynamic) -> i64:\n    return 1\n', encoding="utf-8"
        )
        res = run(
            [COMPILER, "build", bad_type, "--kind", "cdylib", "-o", Path(td) / "badtype.dll"]
        )
        require(res.returncode != 0, "managed dynamic boundary unexpectedly compiled")
        require(
            "concrete C ABI type" in (res.stdout + res.stderr),
            "missing actionable managed-value diagnostic",
        )

        bad_ptr = Path(td) / "badptr.lm"
        bad_ptr.write_text(
            'export fn bad(p: ptr) -> i64:\n    return 0\n', encoding="utf-8"
        )
        res = run(
            [COMPILER, "build", bad_ptr, "--kind", "cdylib", "-o", Path(td) / "badptr.dll"]
        )
        require(res.returncode != 0, "unsafe pointer boundary unexpectedly compiled")
        require(
            "unsafe" in (res.stdout + res.stderr),
            "missing actionable unsafe-pointer diagnostic",
        )

    print("PASS: DLL ABI test")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
