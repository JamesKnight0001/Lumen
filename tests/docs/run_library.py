#!/usr/bin/env python3
"""Run every example in docs/syntax/library.md on every engine (DOC-04).

    python Lumen/tests/docs/run_library.py                  # all engines
    python Lumen/tests/docs/run_library.py --engines vm     # one engine

A row is ``| `json.pretty(value, indent)` | what it does | `example` -> `result` |``.
The example is one expression. Its result is what `print` shows for it. The
compiler's own tests check that each function has a row with its parameters.
"""
from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
PAGE = ROOT / "docs" / "syntax" / "library.md"
EXE = ".exe" if os.name == "nt" else ""
ROW = re.compile(r"^\| `(\w+)\.(\w+)\((.*?)\)` \| (.*) \| (.*) \|$")
EXAMPLE = re.compile(r"^`(.+)` -> `(.*)`$")
ENGINES = {
    "interp": ["run", "--interp"],
    "vm": ["run", "--vm"],
    "llvm": ["build", "--backend", "llvm"],
    "asm": ["build", "--backend", "asm"],
}


def examples():
    """(line, module names, expression, result) of each row with an example."""
    rows = []
    for number, line in enumerate(PAGE.read_text(encoding="utf-8").splitlines(), 1):
        row = ROW.match(line)
        if not row or not row[5].strip():
            continue
        example = EXAMPLE.match(row[5].strip())
        if not example:
            sys.exit(f"library.md:{number}: an example is `expression` -> `result`, not {row[5]!r}")
        rows.append((number, example[1], example[2]))
    return rows


def program(rows):
    modules = {m[1] for line in PAGE.read_text(encoding="utf-8").splitlines() if (m := ROW.match(line))}
    text = " ".join(re.sub(r'"(?:[^"\\]|\\.)*"', '""', e) for _, e, _ in rows)
    used = sorted(m for m in modules if re.search(rf"\b{m}\.", text))
    lines = [f"import {m}" for m in used] + ["", "fn main():"]
    return "\n".join(lines + [f"    print({e})" for _, e, _ in rows]) + "\n"


def run(lumen, engine, folder):
    env = {k: v for k, v in os.environ.items() if not k.startswith("LUMEN_")}
    env["LUMEN_RUN_NATIVE"] = "0"
    command = [lumen, *ENGINES[engine], "library.lm"]
    if engine in ("llvm", "asm"):
        built = subprocess.run([*command, "-o", f"library{EXE}"], cwd=folder, env=env, capture_output=True)
        if built.returncode:
            return [], built.stderr.decode("utf-8", "replace")
        command = [str(folder / f"library{EXE}")]
    ran = subprocess.run(command, cwd=folder, env=env, capture_output=True, timeout=300)
    out = ran.stdout.decode("utf-8", "replace").replace("\r\n", "\n").split("\n")[:-1]
    return out, ran.stderr.decode("utf-8", "replace") if ran.returncode else ""


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    default = "interp,vm,llvm,asm" if os.name == "nt" else "interp,vm,llvm"
    parser.add_argument("--engines", default=default)
    args = parser.parse_args()
    lumen = os.environ.get("LUMEN_BIN") or str(ROOT / "compiler" / "target" / "debug" / f"lumen{EXE}")
    rows = examples()
    failed = 0
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        (folder / "library.lm").write_text(program(rows), encoding="utf-8")
        for engine in args.engines.split(","):
            out, error = run(lumen, engine, folder)
            for (number, expression, want), got in zip(rows, out):
                if got != want:
                    failed += 1
                    print(f"FAIL {engine} library.md:{number}: {expression} -> {got}, not {want}")
            if error or len(out) != len(rows):
                failed += 1
                at = rows[len(out)] if len(out) < len(rows) else rows[-1]
                print(f"FAIL {engine} library.md:{at[0]}: {at[1]} gave {len(out)} of {len(rows)} lines\n{error[:600]}")
    print(f"{'FAIL' if failed else 'PASS'}: {len(rows)} examples on {args.engines}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
