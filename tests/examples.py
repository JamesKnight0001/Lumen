#!/usr/bin/env python3
"""Build every example, run the ones that no other suite runs, and miss none.

    python Lumen/tests/examples.py
    python Lumen/tests/examples.py --only DirectX

The differential suite runs the console examples on every engine, and larger
examples have suites of their own. This script

- builds each example natively. One that cannot be built on this machine is
  listed with its reason, never as a pass, and one that must be refused has to
  fail with its documented message;
- runs the examples in RUNS, with `lumen run` and as a program. The ones with
  windows open on a desktop that nobody sees, and get their windows closed;
- fails for a program that no suite runs and for one that examples/README.md
  does not list.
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

if sys.platform == "win32":
    import windows_desktop

EXAMPLES = ROOT / "examples"

# Programs that show an error on purpose: the build must report this text.
REFUSED = {
    "ffi/windows_wrong_arity.lm": "expects 2 argument(s), got 1",
    "ffi/linux_wrong_arity.lm": "expects 2 argument(s), got 1",
    "ffi/windows_wrong_type.lm": "expected 'i32', found 'str'",
    "ffi/linux_wrong_type.lm": "expected 'i32', found 'str'",
}


# Examples that run here, with the titles of their windows in order (Windows
# only), or with a pattern for everything they print.
RUNS = {
    "neuralnet/main.lm": r"(?s).*DEMO 1.*accuracy   100.0%\n.*DEMO 2.*noisy accuracy   3/3\n",
    "DirectX/d2d_demo.lm": ["Lumen + Direct2D"],
    "callback/callback_demo.lm": r"top-level windows enumerated: \d+\ncallback fired at least once: true\n",
    "com/com_demo.lm": r"refcount went up on AddRef: true\nrefcount went down on Release: true\n"
                       r"QueryInterface succeeded: true\ndone\n",
    "desktop/main.lm": ["Lumen Notes"],
    "desktop/main_windows.lm": ["Lumen Notes"],
    "desktop/win32_controls_spike.lm": ["Lumen Win32 native controls"],
    "desktop/windows_file_dialog_spike.lm": ["Win32 file dialog probe"],
    "desktop/windows_menu_clipboard_spike.lm": ["Win32 Unicode menu and clipboard probe · 测试"],
    "desktop/windows_timer_spike.lm": ["Lumen Win32 timer probe"],
    "dodge/game.lm": ["Lumen Dodge"],
    "win32ui/demo.lm": ["Lumen UI", "Lumen UI", "Great!", "Save", "Saved"],
}

# Examples that a suite of the gate runs, by the start of their path.
SUITES = {
    "17_ffi_linux.lm": "differential",
    "17_ffi_float.lm": "differential",
    "database/": "database-journey",
    "dodge/server.lm": "dodge-service",
    "ffi/linux": "ffi-linux",
    "ffi/windows": "ffi-windows",
    "kernel/": "kernel-example",
    "notes/": "notes-journey",
    "ports/": "python-ports",
}

# Examples that nothing runs, and why.
NOT_RUN = {
    "desktop/gtk4_": "needs GTK 4 and a display; the steps are in examples/desktop/SMOKE_TEST.md",
    "desktop/main_linux.lm": "needs GTK 4 and a display; the steps are in examples/desktop/SMOKE_TEST.md",
    "desktop/text_change_spike.lm": "needs GTK 4 and a display",
    "desktop/timer_spike.lm": "needs GTK 4 and a display",
}


def programs():
    """The path of each example that is a program, relative to examples/."""
    return [p.relative_to(EXAMPLES).as_posix() for p in sorted(EXAMPLES.rglob("*.lm"))
            if is_program(p.read_text(encoding="utf-8"))]


def gaps():
    """What the tests or the index of the examples leave out."""
    sys.path.insert(0, str(ROOT / "tests"))
    import gate
    import run_tests
    suites = {suite.name for suite in gate.suites()}
    index = (EXAMPLES / "README.md").read_text(encoding="utf-8")
    # A link to the README of a folder stands for all programs in it.
    linked = {link.removesuffix("/README.md") for link in re.findall(r"\]\(([^)#]+)\)", index)}
    console = {case[0] for case in run_tests.CASES}
    found = [f"SUITES names {suite}, which the gate does not have" for suite in SUITES.values() if suite not in suites]
    for name in programs():
        if name not in console and name not in RUNS and not name.startswith((*SUITES, *NOT_RUN)):
            found.append(f"{name} has no test: add it to CASES in run_tests.py, or to RUNS or SUITES here")
        folders = [parent.as_posix() for parent in Path(name).parents][:-1]
        if not linked.intersection([name, *folders]):
            found.append(f"{name} is not in examples/README.md")
    return found + [f"examples/README.md links to {link}, which does not exist"
                    for link in sorted(linked) if "://" not in link and not (EXAMPLES / link).exists()]


def watch(name, command):
    """What is wrong with a run of an example, or None."""
    wanted = RUNS[name]
    if isinstance(wanted, str):
        rc, stdout, stderr = run(command)
        good = rc == 0 and re.fullmatch(wanted, stdout.replace("\r", ""))
        return None if good else f"exit {rc}, printed {(stdout + stderr)[:400]!r}"
    titles, code = windows_desktop.run(command)
    if code is None:
        return f"it did not end after its windows {titles} were closed"
    return None if code == 0 and titles == wanted else f"exit {code}, windows {titles}, wanted {wanted}"


# What an example needs that its own text does not show, because an imported
# module links it.
NEEDS = {
    "desktop/main.lm": "gtk",
    "desktop/main_linux.lm": "gtk",
    "dodge/game.lm": "windows",
    "win32ui/demo.lm": "windows",
}


def skip_reason(name, source):
    """Why this machine cannot build the example, or None."""
    windows = sys.platform == "win32"
    if windows and ("linux" in name or re.search(r'from "[^"]+\.so\b', source)):
        return "Linux only"
    if not windows and (re.search(r'from "\w+\.dll"', source) or "windows" in name or NEEDS.get(name) == "windows"):
        return "Windows only"
    if "lumen_ffi_fixture" in source or "no_such_library" in source:
        return "needs the FFI test library; the ffi suites build and run it"
    uses_gtk = "gtk" in source.lower() or (NEEDS.get(name) == "gtk" and not windows)
    if uses_gtk and not shutil.which("gtk4-demo"):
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
    exe = program(name, out)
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


def run_examples(names, folder):
    """Runs the examples of RUNS among `names`, and returns what went wrong."""
    wrong = []
    for name in [name for name in names if name in RUNS]:
        ways = {"lumen run": [str(lumen_bin()), "run", str(EXAMPLES / name)], "program": [str(program(name, folder))]}
        for way, command in ways.items():
            problem = watch(name, command)
            if problem:
                wrong.append(f"{name} ({way}): {problem}")
    return wrong


def program(name, folder):
    return folder / (name.replace("/", "_") + EXE)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--only", default="", help="build only examples whose path contains this")
    ap.add_argument("--jobs", type=int, default=4)
    args = ap.parse_args()
    paths = [p for p in sorted(EXAMPLES.rglob("*.lm")) if args.only in p.relative_to(EXAMPLES).as_posix()]
    with tempfile.TemporaryDirectory() as td, ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(lambda p: build(p, Path(td)), paths))
        built = [name for name, status, _ in results if status == "pass"]
        wrong = run_examples(built, Path(td))
    wrong += [] if args.only else gaps()
    count = {k: sum(r[1] == k for r in results) for k in ("pass", "fail", "skip", "module")}
    for name, status, detail in results:
        if status in ("fail", "skip"):
            # The gate counts a line that starts with SKIP as a skipped suite.
            print(f"{'FAIL:' if status == 'fail' else '  not built:'} {name}: {detail}")
    print(f"{count['pass']} examples built, {count['fail']} failed, {count['skip']} skipped, "
          f"{count['module']} modules, {sum(name in RUNS for name in built)} run")
    for problem in wrong:
        print(f"FAIL: {problem}")
    ok = count["pass"] and not count["fail"] and not wrong
    print("RESULT: " + ("PASS" if ok else "FAIL"))
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
