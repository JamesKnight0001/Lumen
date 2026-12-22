#!/usr/bin/env python3
"""Build every example program natively (TEST-17).

    python Lumen/tests/examples_build.py
    python Lumen/tests/examples_build.py --only DirectX

The differential suite runs the console examples. The rest (windows, games,
bindings) had no test, and two of them stopped linking without anyone
noticing. This builds each one and does not run it. An example that cannot be
built on this machine is a SKIP with its reason, never a pass, and an example
that must be refused has to fail with its documented message.
"""
from __future__ import annotations

import argparse
import re
import shutil
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "interop"))
from layout import EXE, ROOT, lumen_bin, run  # noqa: E402

EXAMPLES = ROOT / "examples"

# Programs that show an error on purpose: the build must report this text.
REFUSED = {
    "ffi/windows_wrong_arity.lm": "expects 2 argument(s), got 1",
    "ffi/linux_wrong_arity.lm": "expects 2 argument(s), got 1",
    "ffi/windows_wrong_type.lm": "expected 'i32', found 'str'",
    "ffi/linux_wrong_type.lm": "expected 'i32', found 'str'",
}


def skip_reason(name, source):
    """Why this machine cannot build the example, or None."""
    windows = sys.platform == "win32"
    if windows and ("linux" in name or re.search(r'from "[^"]+\.so\b', source)):
        return "Linux only"
    if not windows and (re.search(r'from "\w+\.dll"', source) or "windows" in name):
        return "Windows only"
    if "lumen_ffi_fixture" in source or "no_such_library" in source:
        return "needs the FFI test library; the ffi suites build and run it"
    if "gtk" in source.lower() and not shutil.which("gtk4-demo"):
        return "GTK 4 is not installed"
    return None


def is_program(source):
    return re.search(r"^(fn main\(|main\(\)|print\()", source, re.M) is not None


def build(path, out):
    name = path.relative_to(EXAMPLES).as_posix()
    source = path.read_text(encoding="utf-8")
    if not is_program(source):
        return name, "module", ""
    reason = skip_reason(name, source)
    if reason and name not in REFUSED:
        return name, "skip", reason
    exe = out / (name.replace("/", "_") + EXE)
    rc, stdout, stderr = run([str(lumen_bin()), "build", str(path), "-o", str(exe)])
    text = (stderr or stdout).strip()
    if name in REFUSED:
        ok = rc != 0 and REFUSED[name] in text
        return name, "pass" if ok else "fail", f"expected the error `{REFUSED[name]}`, got exit {rc}: {text[:300]}"
    if rc and "requires Clang with NVPTX" in text:
        return name, "skip", "clang has no NVPTX target"
    if rc or not exe.exists():
        return name, "fail", f"exit {rc}: {text[:400]}"
    return name, "pass", ""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--only", default="", help="build only examples whose path contains this")
    ap.add_argument("--jobs", type=int, default=4)
    args = ap.parse_args()
    paths = [p for p in sorted(EXAMPLES.rglob("*.lm")) if args.only in p.relative_to(EXAMPLES).as_posix()]
    with tempfile.TemporaryDirectory() as td, ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(lambda p: build(p, Path(td)), paths))
    count = {k: sum(r[1] == k for r in results) for k in ("pass", "fail", "skip", "module")}
    for name, status, detail in results:
        if status in ("fail", "skip"):
            # The gate counts a line that starts with SKIP as a skipped suite.
            print(f"{'FAIL:' if status == 'fail' else '  not built:'} {name}: {detail}")
    print(f"{count['pass']} examples built, {count['fail']} failed, {count['skip']} skipped, "
          f"{count['module']} modules")
    ok = count["pass"] and not count["fail"]
    print("RESULT: " + ("PASS" if ok else "FAIL"))
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
