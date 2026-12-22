"""Formatting checks that CI enforces, run in the local gate too (TEST-14).

1. rustfmt accepts the files that are kept formatted.
2. No line added since the base commit has trailing whitespace, a conflict
   marker or a blank line at the end of a file (`git diff --check`). Expected
   outputs and fixtures are exempt in .gitattributes, because their bytes are
   what the tests compare.

The base is BASE_SHA when CI sets it, else the merge base with origin/main.

    python tests/check_format.py
"""
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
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
    print(f"RESULT: {2 - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
