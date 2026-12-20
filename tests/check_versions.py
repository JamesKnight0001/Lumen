"""Fail when a published version string drifts from compiler/Cargo.toml (DOC-01).

Checks the README, the release workflow's default tag, the repository URLs
in Cargo.toml and, when the sibling Lumen_web checkout exists, the website's
VERSION constant. toolchain.lock is reported but not enforced: it pins the
tools of one release and changes only when that release is re-locked
(decision 0011).

    python tests/check_versions.py
"""
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WORKSPACE = os.path.dirname(ROOT)
REPO_URL = "https://github.com/JamesKnight0001/Lumen"


def read(*parts):
    with open(os.path.join(*parts), encoding="utf-8") as fh:
        return fh.read()


def main():
    cargo = read(ROOT, "compiler", "Cargo.toml")
    version = re.search(r'^version\s*=\s*"([^"]+)"', cargo, re.M).group(1)
    problems, passed = [], 0

    def check(what, found, expected):
        nonlocal passed
        if found == expected:
            passed += 1
            print(f"PASS {what}: {found}")
        else:
            problems.append(f"{what}: found {found!r}, expected {expected!r}")
            print(f"FAIL {what}: found {found!r}, expected {expected!r}")

    readme = re.search(r"Lumen v(\d+\.\d+\.\d+)", read(ROOT, "README.md"))
    check("README.md version", readme.group(1) if readme else None, version)
    for key in ("repository", "homepage"):
        m = re.search(rf'^{key}\s*=\s*"([^"]+)"', cargo, re.M)
        check(f"Cargo.toml {key}", m.group(1) if m else None, REPO_URL)

    wf_dir = os.path.join(ROOT, ".github", "workflows")
    for name in sorted(os.listdir(wf_dir)):
        text = read(wf_dir, name)
        for m in re.finditer(r"(?:default:\s*'|INPUT_TAG:-)(\d+\.\d+\.\d+)", text):
            line = text.count("\n", 0, m.start()) + 1
            check(f".github/workflows/{name}:{line} release tag", m.group(1), version)

    site = os.path.join(WORKSPACE, "Lumen_web", "src", "lib", "site.ts")
    if os.path.exists(site):
        m = re.search(r'VERSION\s*=\s*"([^"]+)"', read(site))
        check("Lumen_web site.ts VERSION", m.group(1) if m else None, version)
    else:
        print("note: Lumen_web not beside this checkout; website version not checked")

    lock = re.search(r'"release":\s*"([^"]+)"', read(ROOT, "toolchain.lock"))
    if lock and lock.group(1) != version:
        print(f"note: toolchain.lock pins release {lock.group(1)} (Cargo {version}); "
              "re-locking waits on decision 0011")

    print(f"RESULT: {passed} passed, {len(problems)} failed")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
