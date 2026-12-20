#!/usr/bin/env python3
"""Executed freestanding test: i686 bare metal under QEMU.

The image has no CRT, libc, managed runtime, or GC. QEMU loads it through a
Multiboot header; `entry()`'s i64 result is written to the isa-debug-exit port,
whose process exit code is `(value << 1) | 1` (42 -> 85).

Also verifies:
* the artifact is a 32-bit x86 ELF executable;
* there are no undefined symbols and no dynamic section (nothing to link/load);
* two builds from the same source are byte-identical.
"""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import hosttools  # noqa: E402

ROOT = hosttools.ROOT
COMPILER = hosttools.lumen_bin()
HERE = Path(__file__).resolve().parent
KERNEL = HERE / "kernel.lm"
QEMU = hosttools.qemu("x86_64")
EXPECTED_EXIT = (42 << 1) | 1


def run(cmd, timeout=60):
    return subprocess.run(
        [str(c) for c in cmd],
        text=True,
        capture_output=True,
        timeout=timeout,
    )


def require(ok, message):
    if not ok:
        print(f"FAIL: {message}", file=sys.stderr)
        raise SystemExit(1)


def sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main() -> int:
    if not COMPILER.exists():
        print(f"FAIL: compiler not found at {COMPILER}", file=sys.stderr)
        return 1
    if shutil.which("objdump") is None:
        print("FAIL: objdump must be on PATH", file=sys.stderr)
        return 1

    with tempfile.TemporaryDirectory(prefix="lumen_fs_") as td:
        base = Path(td)
        elf = base / "kernel.elf"
        build = run([COMPILER, "build", KERNEL, "--kind", "freestanding", "-o", elf])
        require(
            build.returncode == 0,
            f"freestanding build failed:\n{build.stdout}\n{build.stderr}",
        )
        require(elf.exists(), "kernel.elf was not produced")

        hdr = run(["objdump", "-f", elf])
        require(hdr.returncode == 0, f"objdump failed:\n{hdr.stderr}")
        require(
            "elf32-i386" in hdr.stdout,
            f"artifact is not an i386 ELF executable:\n{hdr.stdout}",
        )
        secs = run(["objdump", "-h", elf])
        require(
            ".dynamic" not in secs.stdout and ".dynsym" not in secs.stdout,
            "freestanding image unexpectedly depends on a dynamic loader",
        )
        syms = run(["objdump", "-t", elf])
        require(
            "*UND*" not in syms.stdout,
            f"freestanding image has undefined symbols:\n{syms.stdout}",
        )
        text = (base / "kernel.ll").read_text(encoding="utf-8")
        require("target triple = \"i686-unknown-none\"" in text, "wrong IR target")
        require("lumen_gc" not in text and "lumen_str" not in text, "runtime leaked into IR")

        if QEMU is None:
            skipped = hosttools.missing_qemu_line("the i686 boot")
        else:
            skipped = None
            qemu = run(
                [
                    QEMU,
                    "-kernel",
                    elf,
                    "-m",
                    "128M",
                    "-display",
                    "none",
                    "-no-reboot",
                    "-device",
                    "isa-debug-exit,iobase=0xf4,iosize=0x04",
                ],
                timeout=30,
            )
            require(
                qemu.returncode == EXPECTED_EXIT,
                f"QEMU exit {qemu.returncode}, expected {EXPECTED_EXIT} "
                f"(stderr: {qemu.stderr})",
            )
            print("PASS: i686 bare-metal image runs (exit 42 via isa-debug-exit)")

        # Reproducible: same source and flags -> identical bytes.
        elf2 = base / "kernel2.elf"
        build2 = run(
            [COMPILER, "build", KERNEL, "--kind", "freestanding", "-o", elf2, "--repro"]
        )
        require(
            build2.returncode == 0,
            f"second freestanding build failed:\n{build2.stdout}\n{build2.stderr}",
        )
        report_path = base / "kernel2.elf.build.json"
        require(report_path.exists(), "--repro did not write a build report")
        report = json.loads(report_path.read_text(encoding="utf-8"))
        require(report.get("schema") == 1, "build report schema missing")
        require(report.get("target") == "i686-unknown-none", "build report target mismatch")
        require(report.get("backend") == "llvm", "build report backend mismatch")
        require(report.get("source_sha256"), "build report has no source hash")
        artifacts = report.get("artifacts", {})
        require(sha(elf2) in artifacts.values(), "build report artifact hash mismatch")
        require(report.get("toolchain", {}).get("clang"), "build report has no toolchain version")
        require(
            sha(elf) == sha(elf2),
            "freestanding builds are not byte-identical",
        )
        print("PASS: freestanding build is reproducible (report hashes toolchain + artifacts)")

        # Negative: runtime features must be rejected before codegen.
        bad = base / "bad.lm"
        bad.write_text("fn entry() -> i64:\n    print(1)\n    return 0\n", encoding="utf-8")
        res = run([COMPILER, "build", bad, "--kind", "freestanding", "-o", base / "b.elf"])
        require(res.returncode != 0, "print() unexpectedly compiled in freestanding mode")
        require(
            "runtime builtins" in (res.stdout + res.stderr),
            "missing actionable freestanding-subset diagnostic",
        )
        res = run(
            [
                COMPILER,
                "build",
                KERNEL,
                "--kind",
                "freestanding",
                "--target",
                "riscv64-unknown-none",
                "-o",
                base / "c.elf",
            ]
        )
        require(res.returncode != 0, "unsupported target unexpectedly accepted")
        require(
            "unsupported freestanding target" in (res.stdout + res.stderr),
            "missing target diagnostic",
        )
        res = run(
            [
                COMPILER,
                "build",
                KERNEL,
                "--kind",
                "obj",
                "--target",
                "i686-unknown-none",
                "-o",
                base / "c.o",
            ]
        )
        require(res.returncode != 0, "hosted build accepted a cross target")
        require(
            "requires --kind freestanding" in (res.stdout + res.stderr),
            "missing hosted-target diagnostic",
        )

    if skipped:
        print(skipped)
        return 0
    print("PASS: freestanding test")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
