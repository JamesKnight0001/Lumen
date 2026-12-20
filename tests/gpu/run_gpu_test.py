#!/usr/bin/env python3
"""Live NVIDIA GPU test: compiles @gpu PTX kernel, runs on RTX 2070 via nvcuda.dll, verifies 1M f32 vector add."""
import os
import subprocess
import sys
import tempfile

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
LUMEN = os.path.join(ROOT, "compiler", "target", "debug", "lumen.exe")
SRC = os.path.join(os.path.dirname(__file__), "gpu_vecadd.lm")


def main():
    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "gpu_vecadd.exe")
        b = subprocess.run(
            [LUMEN, "build", SRC, "--backend", "llvm", "--gpu-arch", "sm_75", "-o", exe],
            capture_output=True, text=True,
        )
        if b.returncode != 0:
            print("FAIL build gpu_vecadd:", b.stdout, b.stderr)
            sys.exit(1)

        r = subprocess.run([exe], capture_output=True, text=True, timeout=30)
        if r.returncode != 0:
            print("FAIL run gpu_vecadd:", r.returncode, r.stdout, r.stderr)
            sys.exit(1)

        out = r.stdout.strip()
        print(out)
        assert "n=1048576,errs=0" in out, f"unexpected GPU output:\n{out}"
        print("[PASS] live @gpu PTX kernel executed on NVIDIA GPU with 0 errors across 1,048,576 elements!")


if __name__ == "__main__":
    main()
