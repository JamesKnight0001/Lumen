#!/usr/bin/env python3
"""Compile the C runtime with warnings as errors.

    python tests/check_c_warnings.py

`lumen build` compiles the runtime without `-Wall`, so a warning in it shows
nowhere else. Every compiler that is installed (gcc, clang) is asked, because
each one finds other things, and the code for another system is only seen there.
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

RUNTIME = Path(__file__).resolve().parent.parent / "compiler" / "runtime" / "lumen_rt.c"


def main() -> int:
    compilers = [name for name in ("gcc", "clang") if shutil.which(name)]
    if not compilers:
        print("SKIP: neither gcc nor clang is installed")
        return 0
    failed = 0
    with tempfile.TemporaryDirectory(prefix="lumen_warnings_") as folder:
        for name in compilers:
            done = subprocess.run([name, "-O2", "-Wall", "-Werror", "-c", str(RUNTIME), "-o", os.path.join(folder, "rt.o")],
                                  capture_output=True, text=True, encoding="utf-8", errors="replace")
            if done.returncode:
                failed += 1
                shown = [line for line in done.stderr.splitlines() if "error" in line]
                print(f"FAIL {name}\n" + "\n".join(shown[:40] or [done.stderr[-2000:]]))
            else:
                print(f"PASS {name}")
    print(f"RESULT: {len(compilers) - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
