#!/usr/bin/env python3
"""Multithreading + TLS GC + atomics + parallel pool + 256-slot callback stress test."""
import os
import subprocess
import sys
import tempfile

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
LUMEN = os.path.join(ROOT, "compiler", "target", "debug", "lumen.exe" if os.name == "nt" else "lumen")
SRC = os.path.join(os.path.dirname(__file__), "mt_stress.lm")


def main():
    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "mt_stress.exe")
        b = subprocess.run([LUMEN, "build", SRC, "--backend", "llvm", "-o", exe], capture_output=True, text=True)
        if b.returncode != 0:
            print("FAIL build mt_stress:", b.stdout, b.stderr)
            sys.exit(1)

        env = dict(os.environ)
        env["LUMEN_GC_STRESS"] = "1"
        r = subprocess.run([exe], capture_output=True, text=True, env=env, timeout=60)
        if r.returncode != 0:
            print("FAIL run mt_stress:", r.returncode, r.stdout, r.stderr)
            sys.exit(1)

        out = r.stdout.replace("\r\n", "\n")
        print(out, end="")
        # Check exact mathematical results:
        # 1..40 sum = 40*41/2 = 820
        # mt_gc_sum = 4 * (sum(0..399)=79800 + 8*1) = 4 * 79808 = 319232
        assert "atomic8=800000,join_sum=36" in out, f"unexpected atomic8:\n{out}"
        assert "sync=1000,2000,820" in out, f"unexpected sync:\n{out}"
        assert "par10m=10000000," in out, f"unexpected par10m:\n{out}"
        assert "mt_gc_sum=319232" in out, f"unexpected mt_gc_sum:\n{out}"
        assert "cbs_freed=40" in out, f"unexpected cbs_freed:\n{out}"
        print("[PASS] multithreading, TLS GC stress, parallel pool, sync, atomics, 256-slot callbacks all passed!")


if __name__ == "__main__":
    main()
