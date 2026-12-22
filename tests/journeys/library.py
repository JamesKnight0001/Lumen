#!/usr/bin/env python3
"""Library journey: write a package, then use it from another project (PKG-01).

    python Lumen/tests/journeys/library.py --case path

Creates a library with `lumen new --lib`, tests and documents it, adds it to
an app with `lumen add <name> --path <dir>` and compares the app's output on
every engine. Then it checks that mistakes at the package boundary name the
right file and line. All paths contain a space, and nothing uses the network.
Set LUMEN_BIN to choose the compiler.
"""
from __future__ import annotations

import argparse
import os
import platform
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
EXE = ".exe" if os.name == "nt" else ""
CLEARED_ENV = ("LUMEN_VM", "LUMEN_VM_STRICT", "LUMEN_RUN_NATIVE", "LUMEN_NO_OPT")

LIB = """\
# shapes library module
from area import circle_area, scale

pub struct Circle:
    radius: float

impl Circle:
    fn area(self) -> float:
        return circle_area(self.radius)

pub fn circle(radius: float) -> Circle:
    return Circle(radius)

fn secret() -> int:
    return 42

pub fn doubled(c: Circle) -> Circle:
    return Circle(scale(c.radius))
"""
AREA = """\
import math

pub fn circle_area(r: float) -> float:
    return math.floor(r * r * 3.0)

pub fn scale(r: float) -> float:
    return r * 2.0

fn hidden() -> int:
    return 1
"""
LIB_TEST = """\
import shapes

@test
fn area_of_a_circle():
    assert(shapes.circle(2.0).area() == 12.0)
"""
APP = """\
import shapes
from shapes import doubled

fn main():
    let c = shapes.circle(3.0)
    print(c.area(), doubled(c).area())
"""
EXPECTED = "27.0 108.0\n"

# File name, source, and what the error must contain.
MISTAKES = [
    ("private_call.lm", "import shapes\n\nfn main():\n    print(shapes.secret())\n",
     ["'secret' is private in module 'shapes'", "--> private_call.lm:4"]),
    ("private_import.lm", "\nfrom shapes import secret\n\nfn main():\n    print(secret())\n",
     ["'secret' is private in module 'shapes'", "--> private_import.lm:2"]),
    ("misspelled.lm", "import shapes\n\nprint(shapes.circel(1.0))\n",
     ["module 'shapes' has no function 'circel'; did you mean 'circle'?", "--> misspelled.lm:3"]),
    ("wrong_type.lm", 'import shapes\n\nfn main():\n    print(shapes.circle("x"))\n',
     ["expected 'float', found 'str'", "--> wrong_type.lm:4"]),
    ("missing.lm", "import shapes\nimport colours\n",
     ["module 'colours' not found", "lumen add colours", "--> missing.lm:2"]),
]


class Failed(Exception):
    pass


def lumen_bin() -> Path:
    for var in ("LUMEN_BIN", "LUMEN_TEST_COMPILER"):
        if os.environ.get(var):
            return Path(os.environ[var]).resolve()
    return ROOT / "compiler" / "target" / "debug" / f"lumen{EXE}"


def run(cmd, cwd, ok=True, **env):
    full = {k: v for k, v in os.environ.items() if k not in CLEARED_ENV}
    full.update(env)
    p = subprocess.run([str(c) for c in cmd], cwd=cwd, env=full, capture_output=True, timeout=180)
    out = (p.stdout + p.stderr).decode("utf-8", "replace").replace("\r\n", "\n")
    if (p.returncode == 0) != ok:
        raise Failed(f"exit {p.returncode} from {' '.join(map(str, cmd[1:]))}:\n{out}")
    return out


def expect(out: str, *parts: str):
    for part in parts:
        if part not in out:
            raise Failed(f"expected {part!r} in:\n{out}")


def write(path: Path, text: str):
    path.write_text(text, encoding="utf-8", newline="\n")


def path_case(lumen: Path, work: Path):
    lib, app = work / "shapes", work / "app"

    def create_library():
        run([lumen, "new", "--lib", "shapes"], work)
        expect(run([lumen, "test"], lib), "0 failed")
        write(lib / "src" / "lib.lm", LIB)
        write(lib / "src" / "area.lm", AREA)
        write(lib / "tests" / "shapes_test.lm", LIB_TEST)
        expect(run([lumen, "test"], lib), "1 file(s) passed; 0 failed")

    def document_public_api():
        out = run([lumen, "doc", "--pub-only"], lib)
        expect(out, "pub fn circle(radius: float) -> Circle", "pub fn scale")
        if "secret" in out or "hidden" in out:
            raise Failed(f"private functions in the public docs:\n{out}")

    def add_to_app():
        run([lumen, "new", "app"], work)
        run([lumen, "add", "shapes", "--path", "../shapes"], app)
        expect((app / "lumen.toml").read_text(encoding="utf-8"), 'path = "../shapes"')
        write(app / "src" / "main.lm", APP)

    def same(out):
        if out != EXPECTED:
            raise Failed(f"expected {EXPECTED!r}, got {out!r}")

    def on(*args, **env):
        return lambda: same(run([lumen, *args, "src/main.lm"], app, **env))

    def built(backend):
        def check():
            exe = app / f"app_{backend}{EXE}"
            run([lumen, "build", "--backend", backend, "src/main.lm", "-o", exe], app)
            same(run([exe], app))

        return check

    def mistake(name, source, parts):
        def check():
            write(app / name, source)
            expect(run([lumen, "run", name], app, ok=False), *parts)
            expect(run([lumen, "check", name], app, ok=False), *parts)

        return check

    def mistake_inside_the_library():
        write(lib / "src" / "lib.lm", LIB.replace("import circle_area, scale", "import circle_area, scale, hidden"))
        out = run([lumen, "run", "src/main.lm"], app, ok=False)
        write(lib / "src" / "lib.lm", LIB)
        expect(out, "'hidden' is private in module 'area'", "shapes/src/lib.lm:2")

    def unknown_options():
        expect(run([lumen, "add", "--lib", "x"], app, ok=False), "unknown option '--lib'")
        expect(run([lumen, "install", "--lockd"], app, ok=False), "unknown option '--lockd'")
        expect(run([lumen, "add", "--help"], app), "USAGE:", "lumen add")

    def remove_it():
        run([lumen, "remove", "shapes"], app)
        expect(run([lumen, "run", "src/main.lm"], app, ok=False), "module 'shapes' not found")

    steps = [
        ("create and test the library", create_library),
        ("document its public API", document_public_api),
        ("add it to an app", add_to_app),
        ("run on the VM", on("run", "--vm", LUMEN_VM_STRICT="1", LUMEN_RUN_NATIVE="0")),
        ("run on the interpreter", on("run", "--interp", LUMEN_RUN_NATIVE="0")),
        ("build with LLVM", built("llvm")),
    ]
    if os.name == "nt" and platform.machine().lower() in ("amd64", "x86_64"):
        steps.append(("build with ASM", built("asm")))
    steps += [(f"error for {n[:-3].replace('_', ' ')}", mistake(n, s, p)) for n, s, p in MISTAKES]
    steps += [
        ("error inside the library", mistake_inside_the_library),
        ("unknown options and --help", unknown_options),
        ("remove it", remove_it),
    ]
    return steps


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--case", choices=["path"], default="path")
    ap.parse_args()
    lumen = lumen_bin()
    if not lumen.is_file():
        print(f"FAIL no compiler at {lumen}\nRESULT: FAIL")
        return 1
    work = Path(tempfile.mkdtemp(prefix="lumen library "))
    passed = 0
    try:
        for name, step in path_case(lumen, work):
            try:
                step()
            except (Failed, OSError, subprocess.TimeoutExpired) as e:
                # Later steps build on earlier ones.
                print(f"FAIL {name}: {e}\nRESULT: {passed} passed, 1 failed")
                return 1
            print(f"PASS {name}")
            passed += 1
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print(f"RESULT: {passed} passed, 0 failed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
