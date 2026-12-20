#!/usr/bin/env python3
"""Production Windows .sys driver FFI test: links synthetic ntoskrnl.lib and verifies PE32+ Native imports via objdump."""
import os
import subprocess
import sys
import tempfile

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
LUMEN = os.path.join(ROOT, "compiler", "target", "debug", "lumen.exe")
LLD_LINK = r"C:\msys64\mingw64\bin\lld-link.exe"
OBJDUMP = r"C:\msys64\mingw64\bin\objdump.exe"
SRC = os.path.join(os.path.dirname(__file__), "driver_ffi.lm")

NTOS_DEF = """LIBRARY ntoskrnl.exe
EXPORTS
    DbgPrint
    ExAllocatePool2
    ExFreePoolWithTag
"""


def main():
    with tempfile.TemporaryDirectory() as tmp:
        def_path = os.path.join(tmp, "ntoskrnl.def")
        lib_path = os.path.join(tmp, "ntoskrnl.lib")
        sys_path = os.path.join(tmp, "driver_ffi.sys")
        with open(def_path, "w") as f:
            f.write(NTOS_DEF)

        mklib = subprocess.run(
            [LLD_LINK, f"/def:{def_path}", "/machine:x64", f"/out:{lib_path}"],
            capture_output=True, text=True,
        )
        if mklib.returncode != 0:
            print("FAIL generate ntoskrnl.lib:", mklib.stdout, mklib.stderr)
            sys.exit(1)

        b = subprocess.run(
            [
                LUMEN, "build", SRC,
                "--kind", "freestanding",
                "--target", "x86_64-pc-windows-msvc",
                "--lib-path", tmp,
                "--link-lib", "ntoskrnl",
                "--mcmodel=kernel",
                "--no-red-zone",
                "-o", sys_path,
            ],
            capture_output=True, text=True,
        )
        if b.returncode != 0 or not os.path.exists(sys_path):
            print("FAIL build driver_ffi.sys:", b.stdout, b.stderr)
            sys.exit(1)

        od = subprocess.run([OBJDUMP, "-p", sys_path], capture_output=True, text=True)
        if od.returncode != 0:
            print("FAIL objdump:", od.stderr)
            sys.exit(1)
        out = od.stdout
        assert "Subsystem" in out and "00000001" in out, f"expected Subsystem 1 (Native):\n{out}"
        assert "ntoskrnl.exe" in out, f"missing ntoskrnl.exe import:\n{out}"
        for sym in ("DbgPrint", "ExAllocatePool2", "ExFreePoolWithTag"):
            assert sym in out, f"missing import {sym}:\n{out}"
        print("[PASS] built PE32+ Native .sys driver importing DbgPrint, ExAllocatePool2, ExFreePoolWithTag from ntoskrnl.exe")


if __name__ == "__main__":
    main()
