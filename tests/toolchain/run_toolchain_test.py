#!/usr/bin/env python3
"""Check `lumen doctor --json` against the checked-in toolchain lock.

Default mode validates structure and reports version drift. `--strict` fails on
drift; use it when producing a release artifact whose reproducibility claim is
tied to the exact versions in toolchain.lock.
"""
from __future__ import annotations

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
COMPILER = ROOT / "compiler" / "target" / "debug" / "lumen.exe"
LOCK = ROOT / "toolchain.lock"


def require(ok, message):
    if not ok:
        print(f"FAIL: {message}", file=sys.stderr)
        raise SystemExit(1)


def version_of(text: str) -> str | None:
    m = re.search(r"(\d+\.\d+\.\d+)", text)
    return m.group(1) if m else None


def main() -> int:
    strict = "--strict" in sys.argv
    require(COMPILER.exists(), f"compiler not found at {COMPILER}")
    lock = json.loads(LOCK.read_text(encoding="utf-8"))
    require(lock.get("schema") == 1, "toolchain.lock schema mismatch")
    require(lock.get("target") == "x86_64-pc-windows-gnu", "toolchain.lock target mismatch")

    proc = subprocess.run(
        [str(COMPILER), "doctor", "--json"], text=True, capture_output=True
    )
    require(proc.returncode == 0, f"doctor --json failed:\n{proc.stdout}\n{proc.stderr}")
    report = json.loads(proc.stdout)
    require(report.get("schema") == 1, "doctor report schema mismatch")
    require(report.get("ready") is True, "doctor says the toolchain is not ready")
    require(report.get("target") == lock["target"], "doctor target mismatch")
    tools = report.get("tools", {})
    for name in ("gcc", "clang", "lld"):
        require(isinstance(tools.get(name), dict), f"doctor did not find {name}")

    drift = []
    for name, expected in lock["tools"].items():
        if name == "lumen":
            actual = report.get("compiler")
        elif name == "python":
            actual = f"{sys.version_info.major}.{sys.version_info.minor}.{sys.version_info.micro}"
        elif name == "qemu":
            qemu = subprocess.run(
                ["qemu-system-i386", "--version"], text=True, capture_output=True
            )
            actual = version_of(qemu.stdout)
        elif name == "rustc":
            rustc = subprocess.run(["rustc", "--version"], text=True, capture_output=True)
            actual = version_of(rustc.stdout)
        else:
            actual = version_of(tools.get(name, {}).get("version", ""))
        if actual != expected:
            drift.append(f"{name}: lock={expected} actual={actual}")

    if drift:
        message = "toolchain drift:\n  " + "\n  ".join(drift)
        if strict:
            print(f"FAIL: {message}", file=sys.stderr)
            return 1
        print(f"WARN: {message}")
    else:
        print("PASS: toolchain matches toolchain.lock exactly")

    print(
        "PASS: doctor --json reports target, backend, and tool paths "
        f"(backend={report.get('backend')})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
