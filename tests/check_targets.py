#!/usr/bin/env python3
"""Type-check the compiler for the other hosts it supports (TEST-18).

    python tests/check_targets.py

Code for Linux and macOS is left out of a Windows build, and the other way
round, so an error in it stays hidden until someone builds there. `cargo
check` needs no linker, only the target's standard library: `rustup target
add <target>`. A target that is not installed is named in the output.
"""
from __future__ import annotations

import subprocess
import sys
from pathlib import Path

MANIFEST = Path(__file__).resolve().parent.parent / "compiler" / "Cargo.toml"
TARGETS = ["x86_64-pc-windows-gnu", "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "aarch64-apple-darwin"]


def main() -> int:
    try:
        listed = subprocess.run(["rustup", "target", "list", "--installed"], capture_output=True, text=True)
    except FileNotFoundError:
        print("SKIP: rustup is not installed")
        return 0
    installed = [t for t in TARGETS if t in listed.stdout.split()]
    failed = 0
    for target in TARGETS:
        if target not in installed:
            print(f"  not checked: {target} is not installed")
            continue
        done = subprocess.run(["cargo", "check", "--manifest-path", str(MANIFEST), "--target", target, "--all-targets"],
                              capture_output=True, text=True, encoding="utf-8", errors="replace")
        if done.returncode or "\nwarning: " in "\n" + done.stderr:
            failed += 1
            print(f"FAIL {target}\n{done.stderr[-3000:]}")
        else:
            print(f"PASS {target}")
    if not installed:
        print("SKIP: no target is installed")
        return 0
    print(f"RESULT: {len(installed) - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
