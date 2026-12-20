#!/usr/bin/env python3
"""Build and statically inspect the kernel-image skeleton.

This proves the image/link contract only: PE32+ native subsystem, a non-zero
entry point, no imports, and reproducible bytes. It does NOT load the image;
test signing, a disposable VM, and a reviewed DriverUnload path are absent.
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
SOURCE = HERE / "driver.c"
LLD_LINK = Path("C:/msys64/mingw64/bin/lld-link.exe")
EXPECTED = ["Subsystem", "00000001", "(NT native)"]


def run(cmd, cwd=None):
    return subprocess.run(
        [str(c) for c in cmd], cwd=str(cwd) if cwd else None,
        text=True, capture_output=True,
    )


def require(ok, message):
    if not ok:
        print(f"FAIL: {message}", file=sys.stderr)
        raise SystemExit(1)


def main() -> int:
    clang = shutil.which("clang")
    require(clang is not None, "clang must be on PATH")
    linker = LLD_LINK if LLD_LINK.exists() else shutil.which("lld-link")
    require(linker is not None, "lld-link must be on PATH")
    if shutil.which("objdump") is None:
        print("SKIP: objdump is unavailable, cannot inspect the PE image")
        return 0

    src = SOURCE.read_text(encoding="utf-8")
    for forbidden in ("Wdf", "MmMapIoSpace", "READ_REGISTER", "WRITE_REGISTER",
                      "KeAcquireSpinLock", "ZwOpenFile"):
        require(forbidden not in src, f"kernel skeleton unexpectedly uses {forbidden}")

    with tempfile.TemporaryDirectory(prefix="lumen_kernel_") as td:
        base = Path(td)
        obj = base / "driver.obj"
        sys_path = base / "driver.sys"
        cc = run([clang, "--target=x86_64-pc-windows-msvc", "-ffreestanding",
                  "-fno-stack-protector", "-fno-builtin", "-c", SOURCE, "-o", obj])
        require(cc.returncode == 0, f"compile failed:\n{cc.stdout}\n{cc.stderr}")

        link_args = ["/SUBSYSTEM:NATIVE", "/ENTRY:DriverEntry", "/NODEFAULTLIB",
                     "/MACHINE:X64", "/Brepro", f"/OUT:{sys_path}", obj]
        ld = run([linker, *link_args])
        require(ld.returncode == 0, f"link failed:\n{ld.stdout}\n{ld.stderr}")
        require(sys_path.exists(), "driver.sys was not produced")

        hdr = run(["objdump", "-f", sys_path])
        require("pei-x86-64" in hdr.stdout, f"not a PE32+ image:\n{hdr.stdout}")
        require("start address 0x" in hdr.stdout and "0x0000000000000000" not in hdr.stdout,
                f"entry point is missing:\n{hdr.stdout}")

        pe = run(["objdump", "-p", sys_path])
        require(pe.returncode == 0, f"objdump -p failed:\n{pe.stderr}")
        require(all(x in pe.stdout for x in EXPECTED), "image is not NT native subsystem")
        require("DLL Name" not in pe.stdout, "kernel skeleton has an import")
        require("Export Address Table" not in pe.stdout, "kernel skeleton exports symbols")

        first = sys_path.read_bytes()
        again = base / "driver2.sys"
        args2 = list(link_args)
        args2[args2.index(f"/OUT:{sys_path}")] = f"/OUT:{again}"
        ld2 = run([linker, *args2])
        require(ld2.returncode == 0, f"second link failed:\n{ld2.stderr}")
        require(first == again.read_bytes(), "kernel image rebuild is not byte-identical")

        print("PASS: kernel skeleton builds (PE32+ NT native, no imports, deterministic)")
        print("SKIP: no signed test VM; the image was NOT loaded or unloaded. "
              "Driver Verifier, signing, and IRQL review are still required.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
