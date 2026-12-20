#!/usr/bin/env python3
"""Verify upgraded freestanding targets:
1) i686-unknown-none bare-metal driver with COM1 serial I/O + VGA volatile MMIO under QEMU
2) x86_64-pc-windows-msvc native Windows .sys kernel driver PE32+ image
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

ROOT = Path(__file__).resolve().parents[2]
COMPILER = ROOT / "compiler" / "target" / "debug" / "lumen.exe"
SERIAL_LM = ROOT / "tests" / "freestanding" / "driver_serial.lm"
WINDRV_LM = ROOT / "tests" / "kernel" / "driver.lm"
QEMU = Path("C:/msys64/mingw64/bin/qemu-system-x86_64.exe")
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
    require(COMPILER.exists(), f"compiler missing at {COMPILER}")
    objdump = shutil.which("objdump") or shutil.which("llvm-objdump")
    require(objdump is not None, "objdump or llvm-objdump must be on PATH")

    with tempfile.TemporaryDirectory(prefix="lumen_drv_") as td:
        base = Path(td)

        # --- 1. i686 bare-metal driver + QEMU serial + MMIO check ---
        elf = base / "driver_serial.elf"
        b1 = run([COMPILER, "build", SERIAL_LM, "--kind", "freestanding", "-o", elf])
        require(b1.returncode == 0, f"i686 driver build failed:\n{b1.stdout}\n{b1.stderr}")
        require(elf.exists(), "driver_serial.elf missing")

        ll1 = (base / "driver_serial.ll").read_text(encoding="utf-8")
        require("store volatile i16" in ll1, "missing volatile MMIO store in bare-metal IR")
        require("inb" in ll1 and "outb" in ll1, "missing io.in8/out8 inline asm")
        require("fence seq_cst" in ll1, "missing mem.fence in bare-metal IR")

        if os.name == "nt" and QEMU.exists():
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
                    "-serial",
                    "stdio",
                    "-device",
                    "isa-debug-exit,iobase=0xf4,iosize=0x04",
                ],
                timeout=30,
            )
            require(
                qemu.returncode == EXPECTED_EXIT,
                f"QEMU exit {qemu.returncode}, expected {EXPECTED_EXIT} (stderr={qemu.stderr})",
            )
            require(
                "LUMEN-DRV" in qemu.stdout,
                f"expected 'LUMEN-DRV' on QEMU serial output, got: {qemu.stdout!r}",
            )
            print("PASS: i686 bare-metal serial+MMIO driver booted in QEMU ('LUMEN-DRV', exit 42)")
        else:
            print("SKIP: QEMU not available for runtime execution")

        # --- 2. x86_64-pc-windows-msvc Windows .sys kernel driver ---
        sys1 = base / "lumen_drv.sys"
        sys2 = base / "lumen_drv2.sys"
        w1 = run(
            [
                COMPILER,
                "build",
                WINDRV_LM,
                "--kind",
                "freestanding",
                "--target",
                "x86_64-pc-windows-msvc",
                "-o",
                sys1,
                "--repro",
            ]
        )
        require(w1.returncode == 0, f"Windows driver build failed:\n{w1.stdout}\n{w1.stderr}")
        require(sys1.exists(), "lumen_drv.sys missing")

        rep = json.loads((base / "lumen_drv.sys.build.json").read_text(encoding="utf-8"))
        require(rep.get("target") == "x86_64-pc-windows-msvc", "unexpected target in .sys repro report")

        w2 = run(
            [
                COMPILER,
                "build",
                WINDRV_LM,
                "--kind",
                "freestanding",
                "--target",
                "x86_64-pc-windows-msvc",
                "-o",
                sys2,
            ]
        )
        require(w2.returncode == 0, "second .sys build failed")
        require(sha(sys1) == sha(sys2), "Windows .sys build is not deterministic")

        hdr = run(["objdump", "-f", sys1])
        require("pei-x86-64" in hdr.stdout, f"not PE32+:\n{hdr.stdout}")
        require(
            "start address 0x" in hdr.stdout and "0x0000000000000000" not in hdr.stdout,
            f"missing DriverEntry address:\n{hdr.stdout}",
        )

        pe = run(["objdump", "-p", sys1])
        require(pe.returncode == 0, f"objdump -p failed:\n{pe.stderr}")
        require(
            "Subsystem" in pe.stdout and "00000001" in pe.stdout and "(NT native)" in pe.stdout,
            f"image is not NT native subsystem:\n{pe.stdout}",
        )
        require("DLL Name" not in pe.stdout, f"driver unexpectedly imports a DLL:\n{pe.stdout}")

        dis = run(["objdump", "-d", sys1])
        require("__chkstk" not in dis.stdout, "driver unexpectedly calls __chkstk")

        print("PASS: x86_64-pc-windows-msvc .sys driver (PE32+ NT native, DriverEntry, zero imports, no __chkstk, deterministic)")

    print("PASS: baremetal driver test")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
