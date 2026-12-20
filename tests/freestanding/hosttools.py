"""Host tools for the freestanding harnesses.

Each harness finds the compiler and QEMU here instead of hard-coding one
machine's paths, so the same scripts run on Windows, Linux and macOS:

- compiler: $LUMEN_BIN, else $LUMEN_TEST_COMPILER, else the checkout's
  compiler/target/debug/lumen (with .exe on Windows);
- QEMU: $LUMEN_QEMU (the value "none" means "treat QEMU as missing"), else
  qemu-system-<arch> on PATH, else the usual Windows install folders.

When QEMU is missing a harness still runs its image checks, then prints a
line starting with "SKIP:" naming what did not run; tests/gate.py reports
such a run as SKIP, never PASS.
"""
from __future__ import annotations

import os
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXE = ".exe" if os.name == "nt" else ""

_WINDOWS_QEMU_DIRS = (
    Path("C:/msys64/mingw64/bin"),
    Path("C:/msys64/ucrt64/bin"),
    Path("C:/Program Files/qemu"),
)


def lumen_bin() -> Path:
    for var in ("LUMEN_BIN", "LUMEN_TEST_COMPILER"):
        value = os.environ.get(var)
        if value:
            return Path(value)
    return ROOT / "compiler" / "target" / "debug" / f"lumen{EXE}"


def qemu(arch: str = "x86_64") -> Path | None:
    """The qemu-system-<arch> binary, or None when it is not available."""
    configured = os.environ.get("LUMEN_QEMU")
    if configured:
        if configured.lower() == "none":
            return None
        path = Path(configured)
        return path if path.exists() else None
    name = f"qemu-system-{arch}"
    found = shutil.which(name)
    if found:
        return Path(found)
    if os.name == "nt":
        for folder in _WINDOWS_QEMU_DIRS:
            candidate = folder / f"{name}.exe"
            if candidate.exists():
                return candidate
    return None


def missing_qemu_line(what: str) -> str:
    return (
        f"SKIP: qemu-system-x86_64 not found (set LUMEN_QEMU or add it to PATH); "
        f"{what} did not run, image checks passed"
    )
