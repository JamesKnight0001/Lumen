"""Formatting checks that CI enforces, run in the local gate too (TEST-14).

1. rustfmt accepts the files that are kept formatted.
2. No line added since the base commit has trailing whitespace, a conflict
   marker or a blank line at the end of a file (`git diff --check`). Expected
   outputs and fixtures are exempt in .gitattributes, because their bytes are
   what the tests compare.

3. No source file grows past MAX_LINES (TOOL-12). The files that already are
   longer have a limit each in LONG_FILES; lower it when you split one.

The base is BASE_SHA when CI sets it, else the merge base with origin/main.

    python tests/check_format.py
"""
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MAX_LINES = 2000
LONG_FILES = {
    "compiler/src/builtins.rs": 10250,
    "compiler/src/llvmgen.rs": 7600,
    "compiler/tests/integration.rs": 6500,
    "compiler/src/codegen.rs": 6500,
    "compiler/src/llvm_nogc.rs": 5500,
    "compiler/src/vm.rs": 4750,
    "compiler/src/parser.rs": 4600,
    "compiler/src/freestanding.rs": 4550,
    "compiler/src/interp.rs": 4400,
    "compiler/src/main.rs": 3700,
    "compiler/src/stdlib_l2.rs": 3100,
    "compiler/src/types.rs": 3000,
    "compiler/src/opt.rs": 2850,
    "compiler/src/async_lower.rs": 2600,
    "compiler/src/gpugen.rs": 2600,
    "compiler/src/stdlib_l2b.rs": 2450,
    "compiler/src/ffi.rs": 2450,
    "compiler/src/mir.rs": 2350,
}
FORMATTED = ["compiler/src/ffi_callbacks.rs", "compiler/src/ffi_descriptor.rs"]


def run(*cmd):
    p = subprocess.run(cmd, cwd=ROOT, capture_output=True, encoding="utf-8", errors="replace")
    return p.returncode, (p.stdout + p.stderr).strip()


def base_commit():
    sha = os.environ.get("BASE_SHA", "")
    if sha.strip("0") and run("git", "cat-file", "-e", sha + "^{commit}")[0] == 0:
        ref = sha
    else:
        ref = "origin/main"
    rc, out = run("git", "merge-base", ref, "HEAD")
    if rc:
        sys.exit(f"FAIL no base commit: {ref} is not in this clone; fetch it, or set BASE_SHA")
    return out


def too_long():
    rc, out = run("git", "ls-files", "--cached", "--others", "--exclude-standard",
                  "*.rs", "*.c", "*.h", "*.py", "*.lm")
    if rc:
        return out
    found = []
    for name in out.splitlines():
        path = os.path.join(ROOT, name)
        if not os.path.exists(path):
            continue
        with open(path, "rb") as f:
            lines = sum(1 for _ in f)
        limit = LONG_FILES.get(name, MAX_LINES)
        if lines > limit:
            found.append(f"{name}: {lines} lines, the limit is {limit}")
    return "\n".join(found)


def main():
    failed = 0

    def report(name, rc, out, fix):
        nonlocal failed
        print(f"{'FAIL' if rc else 'PASS'} {name}")
        if rc:
            failed += 1
            print(out[:4000])
            print(f"  fix: {fix}")

    report("rustfmt", *run("rustfmt", "--check", "--edition", "2021", *FORMATTED),
           "rustfmt --edition 2021 " + " ".join(FORMATTED))
    base = base_commit()
    report(f"whitespace since {base[:7]}", *run("git", "diff", "--check", base),
           "remove the whitespace on the lines listed above")
    long = too_long()
    report("file sizes", bool(long), long, "move a topic of its own into a new file")
    print(f"RESULT: {3 - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
